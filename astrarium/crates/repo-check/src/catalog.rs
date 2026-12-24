//! Minimal typed view of the production `apps/values.yaml` catalogue.
//!
//! Only the fields needed to enumerate Helm rendering profiles are modelled;
//! the chart-wide keys and Argo CD pass-through fields are ignored.

use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;

/// The production catalogue.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Catalog {
    /// Direct applications.
    #[serde(default)]
    pub applications: Vec<CatalogApplication>,
    /// Multi-instance application sets.
    #[serde(default, rename = "applicationSets")]
    pub application_sets: Vec<CatalogApplicationSet>,
}

/// One direct application entry.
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
    /// Inline e2e metadata.
    #[serde(default)]
    pub e2e: Option<E2eMeta>,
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
    /// Inline e2e metadata.
    #[serde(default)]
    pub e2e: Option<E2eMeta>,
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

/// An Application destination.
#[derive(Clone, Debug, Deserialize)]
pub struct Destination {
    /// The destination namespace.
    #[serde(default)]
    pub namespace: Option<String>,
}

/// Inline e2e metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct E2eMeta {
    /// The optional upgrade test metadata.
    #[serde(default)]
    pub upgrade: Option<UpgradeMeta>,
}

/// Inline e2e upgrade metadata.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UpgradeMeta {
    /// Whether the upgrade test is enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Previous-release values files, resolved relative to the chart.
    #[serde(default)]
    pub from_values: Vec<PathBuf>,
}

/// One resolved catalogue entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    /// The application name, which is also the Helm release name.
    pub name: String,
    /// The resolved `AppProject` name.
    pub project: Option<String>,
    /// The resolved destination namespace.
    pub namespace: String,
    /// The chart or Kustomization directory relative to the repository root.
    pub source: PathBuf,
    /// Production Helm values files relative to the chart.
    pub helm_value_files: Vec<PathBuf>,
    /// Inline e2e metadata.
    pub e2e: Option<E2eMeta>,
}

/// Errors while loading or expanding the catalogue.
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

    /// Expands direct applications and application set elements into entries.
    ///
    /// Elements inherit the application set source and default project, while
    /// their namespace defaults to the element name rather than the
    /// application set. A direct application's missing destination namespace
    /// defaults to the application name, matching the `apps` chart.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError::MissingSource`] when an application has no
    /// source path.
    pub fn expand(&self) -> Result<Vec<CatalogEntry>, CatalogError> {
        let mut entries = Vec::with_capacity(self.applications.len() + self.application_sets.len());
        for application in &self.applications {
            let source =
                application
                    .source
                    .as_ref()
                    .ok_or_else(|| CatalogError::MissingSource {
                        name: application.name.clone(),
                    })?;
            let namespace = application
                .destination
                .as_ref()
                .and_then(|destination| destination.namespace.clone())
                .unwrap_or_else(|| application.name.clone());
            let helm_value_files = source
                .helm
                .as_ref()
                .map_or_else(Vec::new, |helm| helm.value_files.clone());
            entries.push(CatalogEntry {
                name: application.name.clone(),
                project: application.project.clone(),
                namespace,
                source: source.path.clone(),
                helm_value_files,
                e2e: application.e2e.clone(),
            });
        }
        for application_set in &self.application_sets {
            for element in &application_set.elements {
                entries.push(CatalogEntry {
                    name: element.name.clone(),
                    project: element
                        .project
                        .clone()
                        .or_else(|| application_set.project.clone()),
                    namespace: element
                        .namespace
                        .clone()
                        .unwrap_or_else(|| element.name.clone()),
                    source: application_set.source.path.clone(),
                    helm_value_files: vec![element.value_file.clone()],
                    e2e: element.e2e.clone(),
                });
            }
        }
        Ok(entries)
    }
}

const fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Catalog, CatalogEntry, CatalogError};

    fn repository_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    #[test]
    fn expands_a_minimal_catalogue_with_element_overrides_and_defaults() {
        let fixture = r"
applications:
  - name: explicit
    project: proj
    destination:
      namespace: custom
    source:
      path: explicit
      helm:
        valueFiles:
          - values-prod.yaml
  - name: defaulted
    source:
      path: defaulted
    e2e:
      upgrade:
        from_values:
          - values-old.yaml
applicationSets:
  - name: shared
    project: base-project
    source:
      path: shared
    elements:
      - name: first
        valueFile: values.yaml
      - name: second
        project: override-project
        namespace: shared-ns
        valueFile: values-second.yaml
        e2e:
          upgrade:
            enabled: false
            from_values:
              - ignored.yaml
";
        let catalog: Catalog = yaml_serde::from_str(fixture).expect("catalogue");
        let entries = catalog.expand().expect("expanded");
        assert_eq!(
            entries,
            vec![
                CatalogEntry {
                    name: "explicit".to_owned(),
                    project: Some("proj".to_owned()),
                    namespace: "custom".to_owned(),
                    source: PathBuf::from("explicit"),
                    helm_value_files: vec![PathBuf::from("values-prod.yaml")],
                    e2e: None,
                },
                CatalogEntry {
                    name: "defaulted".to_owned(),
                    project: None,
                    namespace: "defaulted".to_owned(),
                    source: PathBuf::from("defaulted"),
                    helm_value_files: Vec::new(),
                    e2e: Some(super::E2eMeta {
                        upgrade: Some(super::UpgradeMeta {
                            enabled: true,
                            from_values: vec![PathBuf::from("values-old.yaml")],
                        }),
                    }),
                },
                CatalogEntry {
                    name: "first".to_owned(),
                    project: Some("base-project".to_owned()),
                    namespace: "first".to_owned(),
                    source: PathBuf::from("shared"),
                    helm_value_files: vec![PathBuf::from("values.yaml")],
                    e2e: None,
                },
                CatalogEntry {
                    name: "second".to_owned(),
                    project: Some("override-project".to_owned()),
                    namespace: "shared-ns".to_owned(),
                    source: PathBuf::from("shared"),
                    helm_value_files: vec![PathBuf::from("values-second.yaml")],
                    e2e: Some(super::E2eMeta {
                        upgrade: Some(super::UpgradeMeta {
                            enabled: false,
                            from_values: vec![PathBuf::from("ignored.yaml")],
                        }),
                    }),
                },
            ]
        );
    }

    #[test]
    fn rejects_an_application_without_a_source() {
        let yaml = "applications:\n  - name: broken\n";
        let catalog: Catalog = yaml_serde::from_str(yaml).expect("catalogue");
        let error = catalog.expand().expect_err("missing source");
        assert!(matches!(error, CatalogError::MissingSource { name } if name == "broken"));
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
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.name.as_str())
                .filter(|name| *name == "stalwart")
                .count(),
            1
        );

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
        let upgrade = stalwart
            .e2e
            .as_ref()
            .and_then(|e2e| e2e.upgrade.as_ref())
            .expect("stalwart upgrade metadata");
        assert!(upgrade.enabled);
        assert_eq!(
            upgrade.from_values,
            vec![PathBuf::from("values-upgrade-from.yaml")]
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
