//! Discovery for catalog `[[declarations]]` entries.
//!
//! Each declaration yields a [`Representation::Version`] occurrence with no
//! pin policy. The observed raw value is the YAML scalar verbatim; `version`
//! is filled only when the scalar is strict `SemVer` after stripping one
//! optional lowercase `v` prefix. Immutable `tag` and `digest` observations
//! stay unset because declarations represent plain version values. The
//! adapter is `helm.chart.app-version` for `Chart.yaml` root `appVersion` and
//! `helm.values.version` for every other declaration site.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use revendor_core::path;
use revendor_core::{Catalog, Declaration, OccurrenceLocator, OccurrenceValue, Representation};

use crate::validation;
use crate::yaml::{YamlDocument, YamlPath};

use super::collector::{self, Collector, DependencySpec};
use super::error::DiscoveryError;
use super::model::{DependencySourceSpec, DiscoveredOccurrence};
use super::observed;
use super::scan;

pub(super) fn discover(
    root: &Path,
    catalog: &Catalog,
    files: &[String],
    collector: &mut Collector,
) -> Result<(), DiscoveryError> {
    for (index, declaration) in catalog.declarations.iter().enumerate() {
        process_declaration(root, catalog, files, index, declaration, collector)?;
    }
    Ok(())
}

fn process_declaration(
    root: &Path,
    catalog: &Catalog,
    files: &[String],
    index: usize,
    declaration: &Declaration,
    collector: &mut Collector,
) -> Result<(), DiscoveryError> {
    let adapter = declaration_adapter(declaration);
    let manager = adapter.split('.').next().unwrap_or("helm");
    if !catalog.managers.is_enabled(manager) || catalog.managers.is_path_excluded(&declaration.file)
    {
        return Ok(());
    }

    let path = YamlPath::new(declaration.path.iter().cloned());
    let locator = path.to_string();
    if files
        .binary_search_by(|candidate| candidate.as_str().cmp(declaration.file.as_str()))
        .is_err()
    {
        return Err(unwalked_declaration_diagnostic(
            root,
            catalog,
            declaration,
            &locator,
        ));
    }
    if declaration.path.is_empty()
        || declaration.path.iter().any(|segment| {
            segment.is_empty() || segment.chars().any(validation::is_control_or_line_break)
        })
    {
        return Err(DiscoveryError::diagnostic(
            &declaration.file,
            &locator,
            "declaration path must contain non-empty literal segments without control characters",
        ));
    }

    let raw = read_declaration_value(root, declaration, &path, &locator)?;

    let repository = declaration.source.repository();
    let preferred_name = declaration
        .dependency
        .clone()
        .unwrap_or_else(|| collector::slugify(repository));
    let spec = DependencySpec {
        identity: format!("github:{}", repository.to_ascii_lowercase()),
        preferred_name,
        explicit_name: declaration.dependency.is_some(),
        source: DependencySourceSpec::Declaration {
            source: declaration.source.clone(),
        },
    };
    let locator_value = OccurrenceLocator::YamlScalar {
        path: declaration.path.clone(),
    };
    let Some(version) = observed::infer_version(&raw) else {
        collector.ensure_locator_available(&declaration.file, &locator_value)?;
        return Err(DiscoveryError::diagnostic(
            &declaration.file,
            &locator,
            "declaration scalar must be a strict SemVer version with an optional lowercase v prefix",
        ));
    };
    let occurrence = DiscoveredOccurrence {
        file: declaration.file.clone(),
        adapter: adapter.to_owned(),
        adapter_version: 1,
        locator: locator_value,
        representation: Representation::Version,
        pin: None,
        artifact: None,
        observed: OccurrenceValue {
            raw,
            version: Some(version),
            tag: None,
            digest: None,
        },
    };
    collector.add_declaration(&spec, index, declaration, occurrence)
}

fn read_declaration_value(
    root: &Path,
    declaration: &Declaration,
    path: &YamlPath,
    locator: &str,
) -> Result<String, DiscoveryError> {
    let source = scan::read_repository_text(root, &declaration.file, locator)?;
    let document = YamlDocument::parse(&source).map_err(|error| {
        DiscoveryError::diagnostic(
            &declaration.file,
            locator,
            format!("invalid YAML declaration file: {error}"),
        )
    })?;
    let scalar = document.scalar_at(path).map_err(|error| {
        DiscoveryError::diagnostic(
            &declaration.file,
            locator,
            format!("declaration path must resolve to a literal scalar: {error}"),
        )
    })?;
    let raw = scalar.value;
    if raw.trim().is_empty() {
        return Err(DiscoveryError::diagnostic(
            &declaration.file,
            locator,
            "declaration scalar must not be empty",
        ));
    }
    if raw.trim() != raw || raw.chars().any(validation::is_control_or_line_break) {
        return Err(DiscoveryError::diagnostic(
            &declaration.file,
            locator,
            "declaration scalar must be a single-line value without surrounding whitespace, control characters, or Unicode line separators",
        ));
    }
    Ok(raw)
}

fn unwalked_declaration_diagnostic(
    root: &Path,
    catalog: &Catalog,
    declaration: &Declaration,
    locator: &str,
) -> DiscoveryError {
    let file = &declaration.file;
    let diagnostic = |message: String| DiscoveryError::diagnostic(file, locator, message);
    let skipped = scan::skipped_directories(catalog);
    if let Some(directory) = file.split('/').find(|segment| *segment == ".git") {
        return diagnostic(format!(
            "declaration file is under skipped directory {directory:?}"
        ));
    }
    for directory in &skipped {
        if file == directory || file.starts_with(&format!("{directory}/")) {
            return diagnostic(format!(
                "declaration file is under skipped directory {directory:?}"
            ));
        }
    }
    if let Err(error) = path::safe_join(root, file) {
        return diagnostic(format!("declaration file path is invalid: {error}"));
    }
    let mut current = root.to_path_buf();
    let segments: Vec<&str> = file.split('/').collect();
    for (index, segment) in segments.iter().enumerate() {
        current.push(*segment);
        let is_last = index + 1 == segments.len();
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return diagnostic(if is_last {
                    "declaration file is missing".to_owned()
                } else {
                    format!(
                        "declaration file directory {} is missing",
                        current.display()
                    )
                });
            }
            Err(error) => {
                return diagnostic(format!("cannot inspect declaration file: {error}"));
            }
        };
        if metadata.file_type().is_symlink() {
            return diagnostic(format!(
                "declaration file must be a regular non-symlink file: path traverses symlink {segment:?}"
            ));
        }
        if is_last && !metadata.is_file() {
            return diagnostic("declaration file is not a regular file".to_owned());
        }
    }
    diagnostic(
        "declaration file is not a regular non-symlink file included in the repository walk"
            .to_owned(),
    )
}

fn declaration_adapter(declaration: &Declaration) -> &'static str {
    if path::basename(&declaration.file) == "Chart.yaml"
        && declaration.path.len() == 1
        && declaration.path[0] == "appVersion"
    {
        "helm.chart.app-version"
    } else {
        "helm.values.version"
    }
}
