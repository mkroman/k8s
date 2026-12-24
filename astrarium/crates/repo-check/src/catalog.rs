//! Minimal typed view of the production `apps/values.yaml` catalogue.
//!
//! `repo-check` reads the full unselected catalogue so every application and
//! `ApplicationSet` element is validated. Astrarium's `astrarium-suite`
//! catalogue adapter exposes only the e2e-selected apps, so this module models
//! the few catalogue fields the offline Helm profiles need and mirrors the
//! adapter's validation and normalization semantics until the shared
//! full-catalogue model from RFD 0010 lands: duplicate names, project
//! existence, destination namespace resolution, relative source paths and
//! relative in-chart values files.
//!
//! Chart-local e2e metadata is loaded from
//! `<root>/<source.path>/<e2e_file>` using the suite's strict public
//! [`E2eFile`](astrarium_suite::manifest::E2eFile), [`E2eApp`] and
//! [`astrarium_suite::e2e_file_schema`] types instead of inline `e2e` fields
//! in `apps/values.yaml`. Every worktree
//! `**/tests/e2e.yaml` file, including dormant files for source directories no
//! catalogue application references, is validated strictly by
//! [`load_local_e2e_metadata`]; active files must key applications that use
//! their source directory, while missing files or keys opt an app out.
//!
//! Unknown chart-wide and Argo CD pass-through fields are ignored.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use astrarium_suite::NamespaceName;
use astrarium_suite::manifest::E2eApp;
use serde::Deserialize;
use thiserror::Error;

use crate::paths;

mod e2e;

pub use e2e::load_local_e2e_metadata;

/// The production catalogue.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Catalog {
    /// Argo CD projects.
    #[serde(default)]
    pub projects: Vec<CatalogProject>,
    /// Direct applications.
    #[serde(default)]
    pub applications: Vec<CatalogApplication>,
    /// Multi-instance application sets.
    #[serde(default, rename = "applicationSets")]
    pub application_sets: Vec<CatalogApplicationSet>,
}

/// One project entry; only its name and destinations are read.
#[derive(Clone, Debug, Deserialize)]
pub struct CatalogProject {
    /// The project name.
    pub name: String,
    /// Project destinations used as the fallback namespace for applications
    /// without an explicit destination.
    #[serde(default)]
    pub destinations: Vec<Destination>,
}

/// One direct application entry.
///
/// Inline e2e fields are no longer part of the catalogue; metadata lives in
/// chart-local `tests/e2e.yaml` files.
#[derive(Clone, Debug, Deserialize)]
pub struct CatalogApplication {
    /// The application name.
    pub name: String,
    /// The `AppProject` name.
    #[serde(default)]
    pub project: Option<String>,
    /// The destination, when set.
    #[serde(default)]
    pub destination: Option<Destination>,
    /// The source, when set.
    #[serde(default)]
    pub source: Option<Source>,
}

/// One application set entry.
#[derive(Clone, Debug, Deserialize)]
pub struct CatalogApplicationSet {
    /// The application set name.
    pub name: String,
    /// The default `AppProject` name.
    #[serde(default)]
    pub project: Option<String>,
    /// The shared source.
    pub source: Source,
    /// One element per rendered Application.
    pub elements: Vec<Element>,
}

/// One application set element.
#[derive(Clone, Debug, Deserialize)]
pub struct Element {
    /// The application name.
    pub name: String,
    /// The `AppProject` override.
    #[serde(default)]
    pub project: Option<String>,
    /// The namespace override; defaults to the element name.
    #[serde(default)]
    pub namespace: Option<String>,
    /// The required element values file.
    #[serde(rename = "valueFile")]
    pub value_file: PathBuf,
}

/// An application or application set source.
#[derive(Clone, Debug, Deserialize)]
pub struct Source {
    /// The chart or Kustomization directory relative to the repository root.
    pub path: PathBuf,
    /// Helm values overrides.
    #[serde(default)]
    pub helm: Option<HelmValues>,
}

/// Helm values file overrides.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct HelmValues {
    /// Production values files, resolved relative to the chart.
    #[serde(default, rename = "valueFiles")]
    pub value_files: Vec<PathBuf>,
}

/// An Application or project destination.
#[derive(Clone, Debug, Deserialize)]
pub struct Destination {
    /// The destination namespace.
    #[serde(default)]
    pub namespace: Option<String>,
}

/// One validated and normalized catalogue entry.
#[derive(Clone, Debug)]
pub struct CatalogEntry {
    /// The application name, which is also the Helm release name.
    pub name: String,
    /// The resolved `AppProject` name.
    pub project: Option<String>,
    /// The resolved destination namespace.
    pub namespace: String,
    /// The normalized chart or Kustomization directory relative to the
    /// repository root.
    pub source: PathBuf,
    /// Normalized production Helm values files relative to the chart.
    pub helm_value_files: Vec<PathBuf>,
    /// Chart-local e2e metadata for this Application, or `None` when the app
    /// opts out or its metadata failed validation.
    pub e2e: Option<E2eApp>,
}

/// Errors while loading, validating or expanding the catalogue.
#[derive(Debug, Error)]
pub enum CatalogError {
    /// The catalogue file could not be read.
    #[error("failed to read catalogue {path}: {source}")]
    Io {
        /// The catalogue path.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The catalogue YAML could not be parsed.
    #[error("failed to parse catalogue {path}: {source}")]
    Parse {
        /// The catalogue path.
        path: PathBuf,
        /// The YAML parse error.
        #[source]
        source: yaml_serde::Error,
    },
    /// An application has no source.
    #[error("catalogue application {name:?} has no source path")]
    MissingSource {
        /// The application name.
        name: String,
    },
    /// Two applications or expanded application set elements share a name.
    #[error("duplicate catalogue application {name:?}")]
    DuplicateApplication {
        /// The duplicated application name.
        name: String,
    },
    /// Two projects share a name.
    #[error("duplicate catalogue project {name:?}")]
    DuplicateProject {
        /// The duplicated project name.
        name: String,
    },
    /// An application or application set element has no project.
    #[error("catalogue application {app:?} has no project; set project")]
    MissingProject {
        /// The application name.
        app: String,
    },
    /// An application or application set element references an undeclared
    /// project.
    #[error("catalogue application {app:?} references unknown project {project:?}")]
    UnknownProject {
        /// The application name.
        app: String,
        /// The undeclared project name.
        project: String,
    },
    /// The resolved destination namespace is not a concrete namespace.
    #[error(
        "catalogue application {app:?} has an invalid destination namespace {namespace:?} (project {project:?}): {reason}"
    )]
    InvalidNamespace {
        /// The application name.
        app: String,
        /// The resolved project name.
        project: String,
        /// The rejected namespace, or an empty string when missing.
        namespace: String,
        /// The reason the namespace was rejected.
        reason: String,
    },
    /// A source path or values file path is absolute, empty or escapes its
    /// root.
    #[error("catalogue application {app:?} has an invalid {kind} path {path:?}: {reason}")]
    InvalidPath {
        /// The application name.
        app: String,
        /// The kind of path, for example `source` or `values file`.
        kind: &'static str,
        /// The rejected path.
        path: PathBuf,
        /// The path validation failure.
        reason: String,
    },
}

impl Catalog {
    /// Loads the catalogue from `path`.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError::Io`] when the file cannot be read and
    /// [`CatalogError::Parse`] when it is not valid catalogue YAML.
    pub fn load(path: &Path) -> Result<Self, CatalogError> {
        let contents = std::fs::read_to_string(path).map_err(|source| CatalogError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        yaml_serde::from_str(&contents).map_err(|source| CatalogError::Parse {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Validates, normalizes and expands direct applications and application
    /// set elements into entries.
    ///
    /// Elements inherit the application set source and default project, while
    /// their namespace defaults to the element name. A direct application
    /// without a destination falls back to the first destination namespace of
    /// its project. Applications and projects must be unique, every project
    /// reference must exist, namespaces must be concrete Kubernetes namespace
    /// names, source paths must be relative to the repository root, and values
    /// files must be relative to the chart directory without escaping it.
    /// Chart-local e2e metadata is attached separately by
    /// [`load_local_e2e_metadata`].
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError`] when the catalogue fails validation or a path
    /// is invalid.
    pub fn expand(&self) -> Result<Vec<CatalogEntry>, CatalogError> {
        let (entries, errors) = self.expand_collecting()?;
        if let Some(error) = errors.into_iter().next() {
            return Err(error);
        }
        Ok(entries)
    }

    /// Expands the catalogue while keeping valid entries alongside per-entry
    /// errors.
    ///
    /// Duplicate project names are fatal because the project index would be
    /// ambiguous. Errors in individual applications or application set
    /// elements (missing or unknown projects, invalid namespaces or paths and
    /// duplicate application names) are returned in input order while other
    /// valid entries are preserved.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError`] when the catalogue has duplicate project
    /// names.
    pub(crate) fn expand_collecting(
        &self,
    ) -> Result<(Vec<CatalogEntry>, Vec<CatalogError>), CatalogError> {
        let projects = index_projects(&self.projects)?;
        let mut seen_names = BTreeSet::new();
        let mut entries = Vec::with_capacity(self.applications.len() + self.application_sets.len());
        let mut errors = Vec::new();
        for application in &self.applications {
            match expand_application(application, &projects, &mut seen_names) {
                Ok(entry) => entries.push(entry),
                Err(error) => errors.push(error),
            }
        }
        for application_set in &self.application_sets {
            for element in &application_set.elements {
                match expand_element(application_set, element, &projects, &mut seen_names) {
                    Ok(entry) => entries.push(entry),
                    Err(error) => errors.push(error),
                }
            }
        }
        Ok((entries, errors))
    }
}

fn index_projects(
    projects: &[CatalogProject],
) -> Result<BTreeMap<String, &CatalogProject>, CatalogError> {
    let mut indexed = BTreeMap::new();
    for project in projects {
        if indexed.insert(project.name.clone(), project).is_some() {
            return Err(CatalogError::DuplicateProject {
                name: project.name.clone(),
            });
        }
    }
    Ok(indexed)
}

fn expand_application(
    application: &CatalogApplication,
    projects: &BTreeMap<String, &CatalogProject>,
    seen_names: &mut BTreeSet<String>,
) -> Result<CatalogEntry, CatalogError> {
    let name = application.name.clone();
    if !seen_names.insert(name.clone()) {
        return Err(CatalogError::DuplicateApplication { name });
    }
    let source = application
        .source
        .as_ref()
        .ok_or_else(|| CatalogError::MissingSource { name: name.clone() })?;
    let project_name = application
        .project
        .as_deref()
        .filter(|project| !project.trim().is_empty())
        .ok_or_else(|| CatalogError::MissingProject { app: name.clone() })?;
    let project =
        projects
            .get(project_name)
            .copied()
            .ok_or_else(|| CatalogError::UnknownProject {
                app: name.clone(),
                project: project_name.to_owned(),
            })?;
    let namespace =
        resolve_destination_namespace(&name, application.destination.as_ref(), project)?;
    let source_path = normalize_catalog_path(&name, "source", &source.path)?;
    let helm_value_files = normalize_helm_values(&name, source)?;
    Ok(CatalogEntry {
        name,
        project: Some(project_name.to_owned()),
        namespace,
        source: source_path,
        helm_value_files,
        e2e: None,
    })
}

fn expand_element(
    application_set: &CatalogApplicationSet,
    element: &Element,
    projects: &BTreeMap<String, &CatalogProject>,
    seen_names: &mut BTreeSet<String>,
) -> Result<CatalogEntry, CatalogError> {
    let name = element.name.clone();
    if !seen_names.insert(name.clone()) {
        return Err(CatalogError::DuplicateApplication { name });
    }
    let project_name = element
        .project
        .as_deref()
        .filter(|project| !project.trim().is_empty())
        .or_else(|| {
            application_set
                .project
                .as_deref()
                .filter(|project| !project.trim().is_empty())
        })
        .ok_or_else(|| CatalogError::MissingProject { app: name.clone() })?;
    let project =
        projects
            .get(project_name)
            .copied()
            .ok_or_else(|| CatalogError::UnknownProject {
                app: name.clone(),
                project: project_name.to_owned(),
            })?;
    let raw_namespace = match &element.namespace {
        Some(namespace) if !namespace.is_empty() => namespace.as_str(),
        _ => name.as_str(),
    };
    let namespace = validate_namespace(&name, &project.name, raw_namespace)?;
    let source_path = normalize_catalog_path(&name, "source", &application_set.source.path)?;
    let value_file = normalize_catalog_path(&name, "valueFile", &element.value_file)?;
    Ok(CatalogEntry {
        name,
        project: Some(project_name.to_owned()),
        namespace,
        source: source_path,
        helm_value_files: vec![value_file],
        e2e: None,
    })
}

fn resolve_destination_namespace(
    app: &str,
    destination: Option<&Destination>,
    project: &CatalogProject,
) -> Result<String, CatalogError> {
    if let Some(destination) = destination {
        let namespace = destination.namespace.as_deref().ok_or_else(|| {
            invalid_namespace(
                app,
                &project.name,
                String::new(),
                "destination namespace is missing",
            )
        })?;
        return validate_namespace(app, &project.name, namespace);
    }
    let Some(destination) = project.destinations.first() else {
        return Err(invalid_namespace(
            app,
            &project.name,
            String::new(),
            "project has no destinations",
        ));
    };
    let namespace = destination.namespace.as_deref().ok_or_else(|| {
        invalid_namespace(
            app,
            &project.name,
            String::new(),
            "project destination namespace is missing",
        )
    })?;
    validate_namespace(app, &project.name, namespace)
}

fn validate_namespace(app: &str, project: &str, namespace: &str) -> Result<String, CatalogError> {
    if namespace.trim().is_empty() || namespace.chars().any(char::is_whitespace) {
        return Err(invalid_namespace(
            app,
            project,
            namespace.to_owned(),
            "must not be blank or contain whitespace",
        ));
    }
    if namespace == "*" {
        return Err(invalid_namespace(
            app,
            project,
            namespace.to_owned(),
            "must not be the wildcard \"*\"",
        ));
    }
    let _ = NamespaceName::new(namespace).map_err(|error| {
        invalid_namespace(app, project, namespace.to_owned(), error.to_string())
    })?;
    Ok(namespace.to_owned())
}

fn invalid_namespace(
    app: &str,
    project: &str,
    namespace: String,
    reason: impl Into<String>,
) -> CatalogError {
    CatalogError::InvalidNamespace {
        app: app.to_owned(),
        project: project.to_owned(),
        namespace,
        reason: reason.into(),
    }
}

fn normalize_catalog_path(
    app: &str,
    kind: &'static str,
    path: &Path,
) -> Result<PathBuf, CatalogError> {
    paths::normalize_relative(path).map_err(|error| CatalogError::InvalidPath {
        app: app.to_owned(),
        kind,
        path: path.to_path_buf(),
        reason: error.to_string(),
    })
}

fn normalize_helm_values(app: &str, source: &Source) -> Result<Vec<PathBuf>, CatalogError> {
    source.helm.as_ref().map_or_else(
        || Ok(Vec::new()),
        |helm| {
            helm.value_files
                .iter()
                .map(|path| normalize_catalog_path(app, "values file", path))
                .collect()
        },
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Catalog, CatalogEntry, CatalogError};

    fn repository_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    fn parse(yaml: &str) -> Result<Vec<CatalogEntry>, CatalogError> {
        let catalog: Catalog = yaml_serde::from_str(yaml).expect("catalogue");
        catalog.expand()
    }

    #[test]
    fn expands_a_minimal_catalogue_with_element_overrides_and_defaults() {
        let fixture = r"
projects:
  - name: proj
    destinations:
      - namespace: custom
  - name: fallback-project
    destinations:
      - namespace: fallback-ns
  - name: base-project
    destinations:
      - namespace: base-ns
  - name: override-project
    destinations:
      - namespace: override-ns
applications:
  - name: explicit
    project: proj
    destination:
      namespace: custom
    source:
      path: ./explicit/
      helm:
        valueFiles:
          - ./values-prod.yaml
  - name: defaulted
    project: fallback-project
    source:
      path: defaulted
applicationSets:
  - name: shared
    project: base-project
    source:
      path: ./shared
    elements:
      - name: first
        valueFile: ./values.yaml
      - name: second
        project: override-project
        namespace: shared-ns
        valueFile: values-second.yaml
";
        let entries = parse(fixture).expect("expanded");
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["explicit", "defaulted", "first", "second"]);
        assert_eq!(entries[0].project.as_deref(), Some("proj"));
        assert_eq!(entries[0].namespace, "custom");
        assert_eq!(entries[0].source, PathBuf::from("explicit"));
        assert_eq!(
            entries[0].helm_value_files,
            vec![PathBuf::from("values-prod.yaml")]
        );
        assert_eq!(entries[1].project.as_deref(), Some("fallback-project"));
        assert_eq!(entries[1].namespace, "fallback-ns");
        assert_eq!(entries[1].source, PathBuf::from("defaulted"));
        assert_eq!(entries[1].helm_value_files, Vec::<PathBuf>::new());
        assert_eq!(entries[2].project.as_deref(), Some("base-project"));
        assert_eq!(entries[2].namespace, "first");
        assert_eq!(entries[2].source, PathBuf::from("shared"));
        assert_eq!(
            entries[2].helm_value_files,
            vec![PathBuf::from("values.yaml")]
        );
        assert_eq!(entries[3].project.as_deref(), Some("override-project"));
        assert_eq!(entries[3].namespace, "shared-ns");
        assert_eq!(entries[3].source, PathBuf::from("shared"));
        assert_eq!(
            entries[3].helm_value_files,
            vec![PathBuf::from("values-second.yaml")]
        );
        assert!(entries.iter().all(|entry| entry.e2e.is_none()));
    }

    #[test]
    fn rejects_an_application_without_a_source() {
        let error = parse("projects: []\napplications:\n  - name: broken\n    project: proj\n")
            .expect_err("missing source");
        assert!(matches!(error, CatalogError::MissingSource { name } if name == "broken"));
    }

    #[test]
    fn rejects_duplicate_application_names_across_applications_and_elements() {
        let fixture = r"
projects:
  - name: proj
applications:
  - name: shared
    project: proj
    destination:
      namespace: ns
    source:
      path: app
applicationSets:
  - name: set
    project: proj
    source:
      path: app
    elements:
      - name: shared
        valueFile: values.yaml
";
        let error = parse(fixture).expect_err("duplicate name");
        assert!(matches!(error, CatalogError::DuplicateApplication { name } if name == "shared"));
    }

    #[test]
    fn collects_valid_entries_alongside_per_entry_errors() {
        let fixture = r"
projects:
  - name: proj
    destinations:
      - namespace: ns
applications:
  - name: unknown-project
    project: missing
    destination:
      namespace: ns
    source:
      path: bad
  - name: good
    project: proj
    source:
      path: good
  - name: bad-path
    project: proj
    source:
      path: ../escape
  - name: good
    project: proj
    source:
      path: duplicate
";
        let catalog: Catalog = yaml_serde::from_str(fixture).expect("catalogue");
        let (entries, errors) = catalog.expand_collecting().expect("collecting expansion");
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["good"]
        );
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(matches!(errors[0], CatalogError::UnknownProject { .. }));
        assert!(matches!(errors[1], CatalogError::InvalidPath { .. }));
        assert!(matches!(
            errors[2],
            CatalogError::DuplicateApplication { .. }
        ));
        assert!(catalog.expand().is_err());
    }

    #[test]
    fn rejects_duplicate_projects() {
        let fixture = r"
projects:
  - name: proj
  - name: proj
applications: []
";
        let error = parse(fixture).expect_err("duplicate project");
        assert!(matches!(error, CatalogError::DuplicateProject { name } if name == "proj"));
    }

    #[test]
    fn rejects_missing_empty_and_unknown_projects() {
        for fixture in [
            "applications:\n  - name: app\n    source:\n      path: app\n",
            "projects:\n  - name: proj\napplications:\n  - name: app\n    project: '  '\n    destination:\n      namespace: ns\n    source:\n      path: app\n",
        ] {
            let error = parse(fixture).expect_err("missing project");
            assert!(matches!(error, CatalogError::MissingProject { app } if app == "app"));
        }

        let fixture = r"
projects:
  - name: proj
applications:
  - name: app
    project: missing
    destination:
      namespace: ns
    source:
      path: app
";
        let error = parse(fixture).expect_err("unknown project");
        assert!(
            matches!(error, CatalogError::UnknownProject { app, project } if app == "app" && project == "missing")
        );

        let fixture = r"
projects:
  - name: proj
applications: []
applicationSets:
  - name: set
    source:
      path: app
    elements:
      - name: app
        valueFile: values.yaml
";
        let error = parse(fixture).expect_err("applicationSet missing project");
        assert!(matches!(error, CatalogError::MissingProject { app } if app == "app"));
    }

    fn app_catalog(project_dest: Option<&str>, app_dest: Option<&str>) -> String {
        let project_dest = project_dest.map_or_else(String::new, |namespace| {
            format!("    destinations:\n      - namespace: {namespace}\n")
        });
        let app_dest = app_dest.map_or_else(String::new, |namespace| {
            format!("    destination:\n      namespace: {namespace}\n")
        });
        format!(
            "projects:\n  - name: proj\n{project_dest}applications:\n  - name: app\n    project: proj\n{app_dest}    source:\n      path: app\n"
        )
    }

    fn element_catalog(namespace: &str) -> String {
        format!(
            "projects:\n  - name: proj\napplicationSets:\n  - name: set\n    project: proj\n    source:\n      path: app\n    elements:\n      - name: app\n        namespace: {namespace}\n        valueFile: values.yaml\n"
        )
    }

    #[test]
    fn resolves_destination_namespaces_and_element_defaults() {
        let valid = r"
projects:
  - name: proj
    destinations:
      - namespace: first
      - namespace: second
applications:
  - name: explicit
    project: proj
    destination:
      namespace: explicit-ns
    source:
      path: app
  - name: fallback
    project: proj
    source:
      path: app
applicationSets:
  - name: set
    project: proj
    source:
      path: app
    elements:
      - name: defaulted
        valueFile: values.yaml
      - name: empty-fallback
        namespace: ''
        valueFile: values.yaml
      - name: element-explicit
        namespace: explicit-ns
        valueFile: values.yaml
";
        let entries = parse(valid).expect("valid namespaces");
        assert_eq!(entries[0].namespace, "explicit-ns");
        assert_eq!(entries[1].namespace, "first");
        assert_eq!(entries[2].namespace, "defaulted");
        assert_eq!(entries[3].namespace, "empty-fallback");
        assert_eq!(entries[4].namespace, "explicit-ns");
    }

    #[test]
    fn rejects_blank_and_wildcard_destination_namespaces() {
        let invalid_cases = [
            ("blank destination", app_catalog(None, Some("'  '"))),
            ("wildcard destination", app_catalog(None, Some("'*'"))),
            ("project without destinations", app_catalog(None, None)),
            ("blank project destination", app_catalog(Some("' '"), None)),
            (
                "wildcard project destination",
                app_catalog(Some("'*'"), None),
            ),
            ("element blank namespace", element_catalog("'   '")),
            ("element wildcard namespace", element_catalog("'*'")),
        ];
        for (label, fixture) in invalid_cases {
            let error = parse(&fixture).expect_err("expected namespace validation error");
            assert!(
                matches!(error, CatalogError::InvalidNamespace { .. }),
                "{label}: {error:?}"
            );
        }
    }

    #[test]
    fn validates_and_normalizes_source_and_value_file_paths() {
        let valid = parse(
            r"
projects:
  - name: proj
applications:
  - name: app
    project: proj
    destination:
      namespace: ns
    source:
      path: ./app//
      helm:
        valueFiles:
          - ./values.yaml
",
        )
        .expect("normalized");
        assert_eq!(valid[0].source, PathBuf::from("app"));
        assert_eq!(
            valid[0].helm_value_files,
            vec![PathBuf::from("values.yaml")]
        );

        for (label, field) in [
            ("absolute source", "path: /abs/app"),
            ("escaping source", "path: ../app"),
            ("empty source", "path: ."),
            (
                "absolute values file",
                "path: app\n      helm:\n        valueFiles:\n          - /abs/values.yaml",
            ),
            (
                "escaping values file",
                "path: app\n      helm:\n        valueFiles:\n          - ../values.yaml",
            ),
        ] {
            let fixture = format!(
                "projects:\n  - name: proj\napplications:\n  - name: app\n    project: proj\n    destination:\n      namespace: ns\n    source:\n      {field}\n"
            );
            let error = parse(&fixture).expect_err("expected invalid path error");
            assert!(
                matches!(error, CatalogError::InvalidPath { .. }),
                "{label}: {error:?}"
            );
        }

        let error = parse(
            r"
projects:
  - name: proj
applicationSets:
  - name: set
    project: proj
    source:
      path: app
    elements:
      - name: app
        valueFile: ../values.yaml
",
        )
        .expect_err("escaping element valueFile");
        assert!(matches!(error, CatalogError::InvalidPath { .. }));
    }

    #[test]
    fn rejects_an_application_set_element_without_value_file() {
        let yaml = r"
applicationSets:
  - name: set
    source:
      path: app
    elements:
      - name: app
";
        assert!(yaml_serde::from_str::<Catalog>(yaml).is_err());
    }

    #[test]
    fn expands_the_real_repository_catalogue_to_34_entries() {
        let root = repository_root();
        let path = root.join("apps/values.yaml");
        if !path.is_file() {
            return;
        }
        let catalog = Catalog::load(&path).expect("catalogue loads");
        let entries = catalog.expand().expect("catalogue expands");
        assert_eq!(entries.len(), 34);
        assert_eq!(catalog.applications.len(), 27);
        assert!(entries.iter().all(|entry| entry.e2e.is_none()));

        let stalwart = entries
            .iter()
            .find(|entry| entry.name == "stalwart")
            .expect("stalwart");
        assert_eq!(stalwart.namespace, "stalwart");
        assert_eq!(stalwart.source, PathBuf::from("stalwart"));
        assert_eq!(
            stalwart.helm_value_files,
            vec![PathBuf::from("values-prod.yaml")]
        );

        let cluster_exporters = entries
            .iter()
            .find(|entry| entry.name == "cluster-exporters")
            .expect("cluster-exporters");
        assert_eq!(
            cluster_exporters.source,
            PathBuf::from("monitoring/cluster-exporters")
        );
        assert_eq!(cluster_exporters.namespace, "monitoring");
        assert_eq!(cluster_exporters.helm_value_files, Vec::<PathBuf>::new());

        let topic_metrics = entries
            .iter()
            .find(|entry| entry.name == "mqtt2prometheus-mqtt-topic")
            .expect("topic metrics element");
        assert_eq!(topic_metrics.namespace, "mqtt2prometheus");
        assert_eq!(topic_metrics.project.as_deref(), Some("mqtt2prometheus"));
        assert_eq!(topic_metrics.source, PathBuf::from("mqtt2prometheus"));
        assert_eq!(
            topic_metrics.helm_value_files,
            vec![PathBuf::from("values-topic-metrics.yaml")]
        );

        let zeta_magistr = entries
            .iter()
            .find(|entry| entry.name == "zeta-magistr")
            .expect("zeta magistr element");
        assert_eq!(zeta_magistr.namespace, "zeta-magistr");
        assert_eq!(zeta_magistr.project.as_deref(), Some("zeta"));
        assert_eq!(
            zeta_magistr.helm_value_files,
            vec![PathBuf::from("values-magistr.yaml")]
        );

        let renovate = entries
            .iter()
            .find(|entry| entry.name == "renovate")
            .expect("renovate");
        assert_eq!(renovate.namespace, "renovate");
        assert_eq!(renovate.source, PathBuf::from("renovate"));
    }
}
