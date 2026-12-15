//! Read-only adapter for the repository's YAML app-of-apps catalogues.
//!
//! The native `astrarium.toml` mode remains the default. A suite can opt in to
//! this adapter with a `[catalog]` table; Astrarium then reads the production
//! `apps/values.yaml` and the e2e `hack/e2e/apps.yaml`, converts the
//! application and applicationSet entries into the native [`ProjectSpec`],
//! [`NamespaceSpec`] and [`AppSpec`] values, and runs the normal manifest
//! validation afterwards.
//!
//! The adapter is read-only. It never deploys the production `apps` chart and
//! never writes the catalogues.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::HelmRepository;
use crate::ValueError;

mod convert;
mod index;
mod model;

#[cfg(test)]
mod test_support;

use self::convert::{app_spec, application_set_applications, namespace_spec, project_spec};
use self::index::{
    CatalogSuite, destination_namespace, index_applications, index_namespaces, index_projects,
};
use self::model::{E2eCatalog, ValuesCatalog};

/// The optional `[catalog]` table in `astrarium.toml`.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogConfig {
    /// Repository-relative path to the production app-of-apps values file.
    pub apps: PathBuf,
    /// Repository-relative path to the e2e application metadata file.
    pub e2e: PathBuf,
    /// A Helm values file shared by every imported app, merged before the
    /// app's own value files. The e2e suite uses it for `global.e2e` probe
    /// defaults.
    #[serde(default)]
    pub common_values: Option<PathBuf>,
}

/// An error while reading or converting a YAML catalogue.
#[derive(Debug, Error)]
pub enum CatalogError {
    /// A catalogue could not be read.
    #[error("failed to read catalog {path}: {source}")]
    Read {
        /// The catalogue path.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// A catalogue is not valid YAML or does not match the expected shape.
    #[error("failed to parse catalog {path}: {source}")]
    Parse {
        /// The catalogue path.
        path: PathBuf,
        /// The YAML parser error.
        #[source]
        source: yaml_serde::Error,
    },
    /// A catalogue path escapes the project root.
    #[error("catalog path {path:?} escapes the project root")]
    PathEscape {
        /// The offending path.
        path: PathBuf,
    },
    /// A catalogue declares the same name more than once.
    #[error("duplicate catalog {kind} {name:?}")]
    Duplicate {
        /// The kind of declaration, for example `application`.
        kind: &'static str,
        /// The duplicated name.
        name: String,
    },
    /// An e2e app has no application in the production catalogue.
    #[error("e2e app {app:?} has no application in {catalog}")]
    MissingApplication {
        /// The e2e app name.
        app: String,
        /// The production catalogue path.
        catalog: PathBuf,
    },
    /// A catalogue application references a project that is not declared.
    #[error("catalog application {app:?} references unknown project {project:?}")]
    MissingProject {
        /// The application name.
        app: String,
        /// The missing project.
        project: String,
    },
    /// An applicationSet element has neither an element-level nor an
    /// applicationSet-level project.
    #[error(
        "catalog applicationSet {application_set:?} element {element:?} has no project; set element.project or applicationSet.project"
    )]
    MissingApplicationSetProject {
        /// The applicationSet name.
        application_set: String,
        /// The element (application) name.
        element: String,
    },
    /// An e2e app requires another app that the e2e catalogue does not declare.
    #[error("e2e app {app:?} requires {required:?}, which is not declared in the e2e catalog")]
    MissingE2eApp {
        /// The app that declares the requirement.
        app: String,
        /// The missing prerequisite.
        required: String,
    },
    /// An application has no destination namespace and its project cannot
    /// supply one.
    #[error(
        "application {app:?} has no destination namespace and project {project:?} has no destinations"
    )]
    MissingNamespace {
        /// The application name.
        app: String,
        /// The project name.
        project: String,
    },
    /// A destination namespace is the wildcard, which is not a real namespace.
    #[error(
        "application {app:?} has no concrete destination namespace; the application destination or project {project:?} uses \"*\""
    )]
    WildcardNamespace {
        /// The application name.
        app: String,
        /// The project name.
        project: String,
    },
    /// An application source directory does not exist.
    #[error("catalog application {app:?} source {path} does not exist")]
    MissingSource {
        /// The application name.
        app: String,
        /// The missing source path.
        path: PathBuf,
    },
    /// An application source has neither a Helm chart nor a Kustomization.
    #[error("catalog application {app:?} source {path} has neither Chart.yaml nor a kustomization")]
    UnknownRenderer {
        /// The application name.
        app: String,
        /// The source path.
        path: PathBuf,
    },
    /// An upgrade test uses an unknown security profile.
    #[error("e2e app {app:?} upgrade.security_profile must be restricted or none (got {value:?})")]
    InvalidUpgradeProfile {
        /// The e2e app name.
        app: String,
        /// The rejected profile.
        value: String,
    },
    /// A catalogue value is not a valid Kubernetes name or duration.
    #[error(transparent)]
    Value(#[from] ValueError),
}

/// Reads both catalogues and converts the test subset to native manifest
/// values.
pub(super) fn load(
    root: &Path,
    apps_path: &Path,
    e2e_path: &Path,
    common_values: Option<&Path>,
) -> Result<CatalogSuite, CatalogError> {
    let values: ValuesCatalog = read_yaml(apps_path)?;
    let e2e: E2eCatalog = read_yaml(e2e_path)?;

    let projects = index_projects(values.projects)?;
    let namespaces = index_namespaces(values.namespaces)?;
    let mut catalog_applications = values.applications;
    catalog_applications.extend(application_set_applications(values.application_sets)?);
    let applications = index_applications(catalog_applications)?;

    let mut selected_projects = BTreeSet::new();
    let mut selected_namespaces = BTreeSet::new();
    for (name, app) in &e2e.apps {
        let catalog_app =
            applications
                .get(name)
                .ok_or_else(|| CatalogError::MissingApplication {
                    app: name.clone(),
                    catalog: apps_path.to_path_buf(),
                })?;
        let project =
            projects
                .get(&catalog_app.project)
                .ok_or_else(|| CatalogError::MissingProject {
                    app: name.clone(),
                    project: catalog_app.project.clone(),
                })?;
        for required in &app.requires {
            if !e2e.apps.contains_key(required) {
                return Err(CatalogError::MissingE2eApp {
                    app: name.clone(),
                    required: required.clone(),
                });
            }
        }
        selected_projects.insert(catalog_app.project.clone());
        selected_namespaces.insert(destination_namespace(catalog_app, project)?);
    }

    for project_name in &selected_projects {
        let Some(project) = projects.get(project_name) else {
            continue;
        };
        for destination in &project.destinations {
            if destination.namespace != "*" {
                selected_namespaces.insert(destination.namespace.clone());
            }
        }
    }

    let converted_projects = projects
        .order
        .iter()
        .filter(|name| selected_projects.contains(*name))
        .map(|name| project_spec(&projects.items[name]))
        .collect::<Result<Vec<_>, _>>()?;

    let converted_namespaces = selected_namespaces
        .iter()
        .map(|name| namespace_spec(name, namespaces.get(name)))
        .collect::<Result<Vec<_>, _>>()?;

    let converted_apps = e2e
        .apps
        .iter()
        .map(|(name, app)| {
            app_spec(
                root,
                apps_path,
                name,
                app,
                &e2e.defaults.upgrade,
                common_values,
                &applications,
                &projects,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;

    Ok(CatalogSuite {
        projects: converted_projects,
        namespaces: converted_namespaces,
        apps: converted_apps,
        helm_repositories: e2e
            .helm_repositories
            .into_iter()
            .map(|repository| HelmRepository {
                name: repository.name,
                url: repository.url,
            })
            .collect(),
    })
}

fn read_yaml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, CatalogError> {
    let source = fs::read_to_string(path).map_err(|source| CatalogError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    yaml_serde::from_str(&source).map_err(|source| CatalogError::Parse {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::test_support::{APPS, E2E, MANIFEST, repository_root, write_catalogs, write_chart};
    use super::*;
    use crate::manifest::{Manifest, ManifestError, RendererKind, UpgradeSecurityProfile};
    use crate::{AppName, NamespaceName};

    #[test]
    fn converts_the_repository_catalogues() {
        let root = repository_root();
        let manifest = Manifest::load(root.join("astrarium.toml")).expect("repository manifest");

        let e2e: E2eCatalog = read_yaml(&root.join("hack/e2e/apps.yaml")).expect("e2e catalog");
        for (name, expected) in &e2e.apps {
            let app = manifest.app(name).unwrap_or_else(|| {
                panic!("{name:?} is in the e2e catalog but not converted");
            });
            assert_eq!(
                app.requires.iter().map(AppName::as_str).collect::<Vec<_>>(),
                expected.requires
            );
            assert_eq!(app.requires_fresh_image, expected.requires_fresh_image);
            assert_eq!(
                app.requires_containerd_config,
                expected.requires_containerd_config
            );
            assert_eq!(app.timeout_seconds, expected.timeout_seconds);
            assert_eq!(app.resources.len(), expected.resources.len());
            for (actual, expected) in app.resources.iter().zip(&expected.resources) {
                assert_eq!(actual.api_version, expected.api_version);
                assert_eq!(actual.kind, expected.kind);
                assert_eq!(
                    actual.namespace.as_ref().map(NamespaceName::as_str),
                    expected.namespace.as_deref()
                );
                assert_eq!(actual.name, expected.name);
            }
            match (&app.prometheus_targets, &expected.prometheus_targets) {
                (Some(actual), Some(expected)) => {
                    assert_eq!(actual.namespace.as_str(), expected.namespace);
                    assert_eq!(actual.service, expected.service);
                    assert_eq!(actual.port, expected.port);
                    assert_eq!(actual.jobs, expected.jobs);
                }
                (None, None) => {}
                (actual, expected) => {
                    panic!("Prometheus targets differ for {name}: {actual:?} vs {expected:?}");
                }
            }
            match (&app.stale_probe_resources, &expected.stale_probe_resources) {
                (Some(actual), Some(expected)) => {
                    assert_eq!(actual.namespace.as_str(), expected.namespace);
                    assert_eq!(actual.resource_names, expected.resource_names);
                    assert_eq!(actual.pod_label_selectors, expected.pod_label_selectors);
                }
                (None, None) => {}
                (actual, expected) => {
                    panic!("stale probe resources differ for {name}: {actual:?} vs {expected:?}");
                }
            }
        }

        assert_eq!(
            manifest
                .app("spegel")
                .expect("spegel")
                .sync_policy
                .retry_limit,
            0
        );
        assert_eq!(
            manifest
                .app("mosquitto")
                .expect("mosquitto")
                .sync_policy
                .retry_limit,
            20
        );

        assert_eq!(
            manifest.app("stalwart").expect("stalwart").common_values,
            Some(PathBuf::from("hack/e2e/values-common.yaml"))
        );
        let upgrade = manifest
            .app("stalwart")
            .expect("stalwart")
            .upgrade
            .as_ref()
            .expect("stalwart upgrade test");
        assert!(upgrade.enabled);
        assert_eq!(upgrade.container.as_deref(), Some("stalwart"));
        assert_eq!(
            upgrade.from_values,
            vec![PathBuf::from("values-upgrade-from.yaml")]
        );
        assert_eq!(upgrade.data_path.as_deref(), Some("/var/lib/stalwart"));
        assert_eq!(upgrade.timeout_seconds, 600);
        assert_eq!(upgrade.security_profile, UpgradeSecurityProfile::Restricted);
        assert!(upgrade.verify_pvc_retention);
        assert!(
            manifest
                .app("mosquitto")
                .expect("mosquitto")
                .upgrade
                .is_none()
        );
    }

    #[test]
    fn converts_application_set_elements_with_project_and_namespace_fallbacks() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_chart(directory.path(), "group");
        write_catalogs(
            directory.path(),
            r#"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
  - name: beta
    destinations:
      - namespace: beta
namespaces:
  - name: alpha
  - name: beta
  - name: custom-namespace
applications: []
applicationSets:
  - name: group
    annotations:
      argocd.argoproj.io/sync-wave: "2"
    project: beta
    source:
      repoURL: https://github.com/example/k8s
      targetRevision: HEAD
      path: group
    elements:
      - name: alpha
        project: alpha
        namespace: custom-namespace
        valueFile: values-custom.yaml
      - name: beta
        valueFile: values-default.yaml
"#,
            r"
apps:
  alpha: {}
  beta: {}
",
        );

        let manifest =
            Manifest::from_toml_str(MANIFEST, directory.path()).expect("catalog manifest");

        let alpha = manifest.app("alpha").expect("alpha");
        assert_eq!(alpha.namespace.as_str(), "custom-namespace");
        assert_eq!(alpha.project.as_ref().expect("project").as_str(), "alpha");
        assert_eq!(alpha.source, PathBuf::from("group"));
        assert_eq!(alpha.renderer, RendererKind::Helm);
        assert_eq!(alpha.values, vec![PathBuf::from("values-custom.yaml")]);
        assert!(alpha.annotations.is_empty());
        assert!(alpha.sync_policy.automated);
        assert!(alpha.sync_policy.prune);
        assert!(alpha.sync_policy.self_heal);

        let beta = manifest.app("beta").expect("beta");
        assert_eq!(beta.namespace.as_str(), "beta");
        assert_eq!(beta.project.as_ref().expect("project").as_str(), "beta");
        assert_eq!(beta.source, PathBuf::from("group"));
        assert_eq!(beta.values, vec![PathBuf::from("values-default.yaml")]);
        assert!(beta.annotations.is_empty());
    }

    #[test]
    fn duplicate_names_between_applications_and_application_sets_are_rejected() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_chart(directory.path(), "alpha");
        write_catalogs(
            directory.path(),
            r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
applicationSets:
  - name: group
    project: alpha
    source:
      path: alpha
    elements:
      - name: alpha
        valueFile: values.yaml
",
            r"
apps:
  alpha: {}
",
        );
        let error = Manifest::from_toml_str(MANIFEST, directory.path()).expect_err("duplicate");
        assert!(
            matches!(
                error,
                ManifestError::Catalog(CatalogError::Duplicate { kind, ref name })
                    if kind == "application" && name == "alpha"
            ),
            "{error:?}"
        );
    }

    #[test]
    fn application_set_element_without_project_is_rejected() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_chart(directory.path(), "group");
        write_catalogs(
            directory.path(),
            r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications: []
applicationSets:
  - name: group
    source:
      path: group
    elements:
      - name: alpha
        valueFile: values.yaml
",
            r"
apps:
  alpha: {}
",
        );
        let error =
            Manifest::from_toml_str(MANIFEST, directory.path()).expect_err("missing project");
        assert!(
            matches!(
                error,
                ManifestError::Catalog(CatalogError::MissingApplicationSetProject {
                    ref application_set,
                    ref element,
                }) if application_set == "group" && element == "alpha"
            ),
            "{error:?}"
        );
    }

    #[test]
    fn rejects_mixed_native_and_catalog_definitions() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = format!(
            "{MANIFEST}\n[[apps]]\nname = \"alpha\"\nnamespace = \"alpha\"\nsource = \"alpha\"\n"
        );
        let error = Manifest::from_toml_str(&source, directory.path()).expect_err("mixed mode");
        assert!(
            matches!(error, ManifestError::Invalid { ref message } if message.contains("catalog mode")),
            "{error:?}"
        );
    }

    #[test]
    fn missing_e2e_application_is_reported() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_catalogs(
            directory.path(),
            r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
",
            r"
apps:
  missing: {}
",
        );
        let error = Manifest::from_toml_str(MANIFEST, directory.path()).expect_err("missing app");
        assert!(
            matches!(
                error,
                ManifestError::Catalog(CatalogError::MissingApplication { ref app, .. })
                    if app == "missing"
            ),
            "{error:?}"
        );
    }

    #[test]
    fn missing_project_is_reported() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_catalogs(
            directory.path(),
            r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: ghost
    source:
      path: alpha
",
            r"
apps:
  alpha: {}
",
        );
        let error =
            Manifest::from_toml_str(MANIFEST, directory.path()).expect_err("missing project");
        assert!(
            matches!(
                error,
                ManifestError::Catalog(CatalogError::MissingProject { ref project, .. })
                    if project == "ghost"
            ),
            "{error:?}"
        );
    }

    #[test]
    fn missing_destination_namespace_is_reported() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_catalogs(
            directory.path(),
            r"
projects:
  - name: alpha
    destinations: []
namespaces: []
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
",
            r"
apps:
  alpha: {}
",
        );
        let error =
            Manifest::from_toml_str(MANIFEST, directory.path()).expect_err("missing namespace");
        assert!(
            matches!(
                error,
                ManifestError::Catalog(CatalogError::MissingNamespace { ref app, ref project })
                    if app == "alpha" && project == "alpha"
            ),
            "{error:?}"
        );
    }

    #[test]
    fn wildcard_destination_namespace_is_rejected() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_catalogs(
            directory.path(),
            r#"
projects:
  - name: alpha
    destinations:
      - namespace: "*"
namespaceResourceBlacklist: []
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
"#,
            r"
apps:
  alpha: {}
",
        );
        let error =
            Manifest::from_toml_str(MANIFEST, directory.path()).expect_err("wildcard namespace");
        assert!(
            matches!(
                error,
                ManifestError::Catalog(CatalogError::WildcardNamespace { ref app, ref project })
                    if app == "alpha" && project == "alpha"
            ),
            "{error:?}"
        );
    }

    #[test]
    fn missing_e2e_prerequisite_is_reported() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_catalogs(
            directory.path(),
            r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
",
            r"
apps:
  alpha:
    requires:
      - missing
",
        );
        let error =
            Manifest::from_toml_str(MANIFEST, directory.path()).expect_err("missing prerequisite");
        assert!(
            matches!(
                error,
                ManifestError::Catalog(CatalogError::MissingE2eApp { ref required, .. })
                    if required == "missing"
            ),
            "{error:?}"
        );
    }

    #[test]
    fn serializes_catalog_manifests_as_native_suites() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_chart(directory.path(), "alpha");
        write_catalogs(directory.path(), APPS, E2E);

        let manifest =
            Manifest::from_toml_str(MANIFEST, directory.path()).expect("catalog manifest");
        assert!(manifest.catalog.is_some());

        let serialized = toml::to_string(&manifest).expect("serialize manifest");
        assert!(!serialized.contains("[catalog]"), "{serialized}");

        let reloaded =
            Manifest::from_toml_str(&serialized, directory.path()).expect("native manifest");
        assert!(reloaded.catalog.is_none());
        assert_eq!(
            reloaded
                .apps
                .iter()
                .map(|app| app.name.as_str())
                .collect::<Vec<_>>(),
            manifest
                .apps
                .iter()
                .map(|app| app.name.as_str())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            reloaded
                .projects
                .iter()
                .map(|project| project.name.as_str())
                .collect::<Vec<_>>(),
            manifest
                .projects
                .iter()
                .map(|project| project.name.as_str())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            reloaded
                .namespaces
                .iter()
                .map(|namespace| namespace.name.as_str())
                .collect::<Vec<_>>(),
            manifest
                .namespaces
                .iter()
                .map(|namespace| namespace.name.as_str())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn catalog_paths_are_shared_inputs() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_chart(directory.path(), "alpha");
        write_catalogs(directory.path(), APPS, E2E);

        let manifest =
            Manifest::from_toml_str(MANIFEST, directory.path()).expect("catalog manifest");
        assert_eq!(
            manifest.project.shared_paths,
            vec![PathBuf::from("apps.yaml"), PathBuf::from("e2e.yaml")]
        );

        // An already-listed catalogue path must not be added twice, and a
        // configured shared values file is shared as well.
        let source = MANIFEST
            .replace(
                "root = \".\"",
                "root = \".\"\nshared_paths = [\"apps.yaml\"]",
            )
            .replace(
                "e2e = \"e2e.yaml\"",
                "e2e = \"e2e.yaml\"\ncommon_values = \"values-common.yaml\"",
            );
        let manifest =
            Manifest::from_toml_str(&source, directory.path()).expect("catalog manifest");
        assert_eq!(
            manifest.project.shared_paths,
            vec![
                PathBuf::from("apps.yaml"),
                PathBuf::from("e2e.yaml"),
                PathBuf::from("values-common.yaml"),
            ]
        );
    }
}
