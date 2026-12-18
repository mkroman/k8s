//! Helm manager discovery: Artifact Hub image annotations and values image
//! scalars.

use std::collections::BTreeSet;
use std::path::Path;

use revendor_core::path;
use revendor_core::{Catalog, OccurrenceLocator, Representation};

use crate::oci::OciReference;
use crate::validation;
use crate::yaml::{BlockScalarStyle, NodeKind, ResolvedNode, YamlDocument, YamlError, YamlPath};

use super::collector::{self, Collector};
use super::error::DiscoveryError;
use super::model::DiscoveredOccurrence;
use super::observed;
use super::scan;
use super::tree;

const ARTIFACT_HUB_PATHS: [&[&str]; 2] = [
    &["annotations", "artifacthub.io/images"],
    &["metadata", "annotations", "artifacthub.io/images"],
];
const ARTIFACT_HUB_ADAPTER: &str = "helm.chart.artifacthub-image";
const VALUES_IMAGE_ADAPTER: &str = "helm.values.image-scalar";

pub(super) fn discover(
    root: &Path,
    catalog: &Catalog,
    files: &[String],
    collector: &mut Collector,
) -> Result<(), DiscoveryError> {
    for file in files {
        if catalog.managers.is_path_excluded(file) {
            continue;
        }
        let name = path::basename(file);
        if name == "Chart.yaml" {
            discover_artifacthub(root, file, collector)?;
        } else if is_values_file(name) {
            discover_values_images(root, file, collector)?;
        }
    }
    Ok(())
}

fn is_values_file(name: &str) -> bool {
    name.starts_with("values")
        && Path::new(name).extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("yaml") || extension.eq_ignore_ascii_case("yml")
        })
}

fn discover_artifacthub(
    root: &Path,
    file: &str,
    collector: &mut Collector,
) -> Result<(), DiscoveryError> {
    let source = scan::read_repository_text(root, file, "<document>")?;
    let document = YamlDocument::parse(&source).map_err(|error| {
        DiscoveryError::diagnostic(
            file,
            "<document>",
            format!("invalid YAML in Chart.yaml: {error}"),
        )
    })?;
    for path in ARTIFACT_HUB_PATHS {
        discover_artifacthub_at(file, &document, path, collector)?;
    }
    Ok(())
}

fn discover_artifacthub_at(
    file: &str,
    document: &YamlDocument<'_>,
    annotation_segments: &[&str],
    collector: &mut Collector,
) -> Result<(), DiscoveryError> {
    let annotation_path = YamlPath::new(annotation_segments.iter().copied());
    let annotation_locator = annotation_path.to_string();
    let block = match document.locate(&annotation_path) {
        Ok(ResolvedNode::BlockScalar(block)) => block,
        Ok(other) => {
            return Err(DiscoveryError::diagnostic(
                file,
                &annotation_locator,
                format!(
                    "expected literal block scalar annotation, found {}",
                    resolved_kind(&other)
                ),
            ));
        }
        Err(
            YamlError::MissingKey { .. }
            | YamlError::UnsupportedFlow { .. }
            | YamlError::AmbiguousYaml { .. }
            | YamlError::UnexpectedType { .. },
        ) => {
            return Ok(());
        }
        Err(error) => {
            return Err(DiscoveryError::diagnostic(
                file,
                &annotation_locator,
                format!("cannot read Artifact Hub annotation: {error}"),
            ));
        }
    };
    if block.style != BlockScalarStyle::Literal {
        return Err(DiscoveryError::diagnostic(
            file,
            &annotation_locator,
            "expected literal block scalar (|) Artifact Hub images annotation, found folded block scalar (>)",
        ));
    }
    let inner = block.parse_inner().map_err(|error| {
        DiscoveryError::diagnostic(
            file,
            &annotation_locator,
            format!("invalid inner YAML in Artifact Hub images annotation: {error}"),
        )
    })?;
    scan_artifacthub_inner(
        file,
        annotation_segments,
        &annotation_locator,
        &inner,
        collector,
    )
}

const fn resolved_kind(node: &ResolvedNode) -> &'static str {
    match node {
        ResolvedNode::Mapping(_) => "mapping",
        ResolvedNode::Sequence(_) => "sequence",
        ResolvedNode::Scalar(_) => "plain or quoted scalar",
        ResolvedNode::BlockScalar(_) => "block scalar",
        ResolvedNode::Null { .. } => "null",
        ResolvedNode::Flow { .. } => "flow-style collection",
        ResolvedNode::Tagged { .. } => "tagged node",
    }
}

fn scan_artifacthub_inner(
    file: &str,
    annotation_segments: &[&str],
    annotation_locator: &str,
    inner: &YamlDocument<'_>,
    collector: &mut Collector,
) -> Result<(), DiscoveryError> {
    let root = inner.root_node();
    if root.anchor.is_some() {
        return Err(DiscoveryError::diagnostic(
            file,
            annotation_locator,
            "Artifact Hub images annotation root must not be anchored",
        ));
    }
    let mut seen_entries = BTreeSet::new();
    match &root.kind {
        NodeKind::Sequence(sequence) => {
            for (index, item) in sequence.items.iter().enumerate() {
                let Some(mapping) = tree::mapping(item) else {
                    continue;
                };
                let Some(name) =
                    tree::mapping_entry(mapping, "name").and_then(tree::literal_scalar)
                else {
                    continue;
                };
                let entry_locator = format!("{annotation_locator}[{index}].name");
                validate_artifacthub_entry_name(file, &entry_locator, name, &mut seen_entries)?;
                let Some(image) =
                    tree::mapping_entry(mapping, "image").and_then(tree::literal_scalar)
                else {
                    continue;
                };
                emit_artifacthub_entry(file, annotation_segments, name, image, collector)?;
            }
            Ok(())
        }
        NodeKind::Mapping(mapping) if !mapping.has_merge => {
            for entry in &mapping.entries {
                if entry.merge {
                    continue;
                }
                validate_artifacthub_entry_name(
                    file,
                    annotation_locator,
                    &entry.key,
                    &mut seen_entries,
                )?;
                let image = if let Some(nested) = tree::mapping(&entry.value) {
                    let Some(image) =
                        tree::mapping_entry(nested, "image").and_then(tree::literal_scalar)
                    else {
                        continue;
                    };
                    image
                } else {
                    let Some(image) = tree::literal_scalar(&entry.value) else {
                        continue;
                    };
                    image
                };
                emit_artifacthub_entry(file, annotation_segments, &entry.key, image, collector)?;
            }
            Ok(())
        }
        _ => Err(DiscoveryError::diagnostic(
            file,
            annotation_locator,
            "Artifact Hub images annotation must be a block sequence or mapping",
        )),
    }
}

fn validate_artifacthub_entry_name(
    file: &str,
    entry_locator: &str,
    entry_name: &str,
    seen_entries: &mut BTreeSet<String>,
) -> Result<(), DiscoveryError> {
    if entry_name.is_empty()
        || entry_name.trim() != entry_name
        || entry_name.chars().any(validation::is_control_or_line_break)
    {
        return Err(DiscoveryError::diagnostic(
            file,
            entry_locator,
            format!(
                "Artifact Hub entry name {entry_name:?} must be trimmed, non-empty, and contain no control characters"
            ),
        ));
    }
    if !seen_entries.insert(entry_name.to_owned()) {
        return Err(DiscoveryError::diagnostic(
            file,
            entry_locator,
            format!("duplicate Artifact Hub entry name {entry_name:?}"),
        ));
    }
    Ok(())
}

fn emit_artifacthub_entry(
    file: &str,
    annotation_segments: &[&str],
    entry_name: &str,
    image: &str,
    collector: &mut Collector,
) -> Result<(), DiscoveryError> {
    let Ok(reference) = OciReference::parse(image) else {
        return Ok(());
    };
    let Some(pin) = observed::pin_policy(&reference) else {
        return Ok(());
    };
    let artifact = valid_token(entry_name).then(|| entry_name.to_owned());
    let occurrence = DiscoveredOccurrence {
        file: file.to_owned(),
        adapter: ARTIFACT_HUB_ADAPTER.to_owned(),
        adapter_version: 1,
        locator: OccurrenceLocator::ArtifactHubImage {
            path: annotation_segments
                .iter()
                .map(|segment| (*segment).to_owned())
                .collect(),
            entry: entry_name.to_owned(),
        },
        representation: Representation::Image,
        pin: Some(pin),
        artifact,
        observed: observed::observed_image(&reference, image.to_owned()),
    };
    collector.add_occurrence(&collector::oci_dependency(&reference), occurrence)
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && !value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
}

fn discover_values_images(
    root: &Path,
    file: &str,
    collector: &mut Collector,
) -> Result<(), DiscoveryError> {
    let source = scan::read_repository_text(root, file, "<document>")?;
    let document = YamlDocument::parse(&source).map_err(|error| {
        DiscoveryError::diagnostic(
            file,
            "<document>",
            format!("invalid YAML in values file: {error}"),
        )
    })?;
    for entry in document.scalar_entries() {
        if !interesting_image_path(&entry.path) {
            continue;
        }
        let Ok(reference) = OciReference::parse(&entry.scalar.value) else {
            continue;
        };
        let Some(pin) = observed::pin_policy(&reference) else {
            continue;
        };
        let occurrence = DiscoveredOccurrence {
            file: file.to_owned(),
            adapter: VALUES_IMAGE_ADAPTER.to_owned(),
            adapter_version: 1,
            locator: OccurrenceLocator::YamlScalar {
                path: entry.path.segments().to_vec(),
            },
            representation: Representation::Image,
            pin: Some(pin),
            artifact: None,
            observed: observed::observed_image(&reference, entry.scalar.value),
        };
        collector.add_occurrence(&collector::oci_dependency(&reference), occurrence)?;
    }
    Ok(())
}

/// Returns whether a YAML path can hold a complete OCI image reference.
///
/// Complete references live in keys named `image` or ending in `image` (such
/// as `probeImage` or `CURL_IMAGE`), or in subkeys under an `image` mapping
/// such as `image.name` or `image.full`. Structural image components (`tag`,
/// `digest`, `repository`, `registry`, pull settings, credentials, and
/// toggles) are excluded even when their values parse as references, and keys
/// that merely begin with `image` (such as `imageProxy`) are not treated as
/// image references.
fn interesting_image_path(path: &YamlPath) -> bool {
    let segments = path.segments();
    let Some(last) = segments.last() else {
        return false;
    };
    if segments.iter().any(|segment| {
        segment.is_empty() || segment.chars().any(validation::is_control_or_line_break)
    }) {
        return false;
    }
    let lower = last.to_ascii_lowercase();
    if excluded_image_subkey(&lower) {
        return false;
    }
    if segments[..segments.len() - 1]
        .iter()
        .any(|segment| image_key(segment))
    {
        return true;
    }
    image_key(last)
}

fn image_key(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower == "image" || lower.ends_with("image")
}

fn excluded_image_subkey(lower: &str) -> bool {
    lower.ends_with("digest")
        || lower.ends_with("tag")
        || lower.ends_with("repository")
        || lower.ends_with("registry")
        || lower.ends_with("pullpolicy")
        || lower.ends_with("pullsecrets")
        || lower.ends_with("pullsecret")
        || matches!(
            lower,
            "secret" | "secretname" | "username" | "password" | "enabled"
        )
}
