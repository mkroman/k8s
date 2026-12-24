//! Minimal repo-specific `astrarium.toml` configuration.
//!
//! The full Astrarium manifest owns much more than offline repository checks
//! need. This module reads only the settings that affect the catalogue and
//! Helm stages while ignoring unknown fields, so the manifest can evolve
//! independently: `[catalog].apps`, `[catalog].e2e_file`,
//! `[catalog].common_values`, `[[catalog.helm_repositories]]`,
//! `[render].helm` and `[render].namespace`. A missing `astrarium.toml` uses
//! the repository defaults. When `[catalog]` is present it must select an
//! `e2e_file` like Astrarium's manifest loader; this minimal reader supports
//! chart-local metadata only, not the legacy central `[catalog].e2e` file.

use std::collections::BTreeSet;
use std::io;
use std::path::{Component, Path, PathBuf};

use astrarium_suite::NamespaceName;
use astrarium_suite::manifest::HelmRepository;
use serde::Deserialize;
use thiserror::Error;
use url::Url;

use crate::paths;

/// The default catalogue path relative to the repository root.
pub const DEFAULT_APPS_PATH: &str = "apps/values.yaml";

/// The default chart-local e2e metadata path relative to each application's
/// source directory.
pub const DEFAULT_E2E_FILE: &str = "tests/e2e.yaml";

/// The default shared kind values path relative to the repository root.
pub const DEFAULT_COMMON_VALUES_PATH: &str = "e2e/values-common.yaml";

/// The default Helm executable name.
pub const DEFAULT_HELM_PROGRAM: &str = "helm";

/// Settings consumed by `repo-check`.
#[derive(Clone, Debug, Default)]
pub struct RepoConfig {
    /// Catalogue settings.
    pub catalog: CatalogSettings,
    /// Render settings.
    pub render: RenderSettings,
}

/// Catalogue settings read from `[catalog]`.
#[derive(Clone, Debug)]
pub struct CatalogSettings {
    /// Repository-relative catalogue path.
    pub apps: PathBuf,
    /// Application-source-relative path to chart-local e2e metadata.
    pub e2e_file: PathBuf,
    /// Repository-relative shared values path for kind profiles.
    pub common_values: PathBuf,
    /// Whether `common_values` was explicitly configured in the manifest.
    pub common_values_explicit: bool,
    /// Helm repositories registered before dependency builds.
    pub helm_repositories: Vec<HelmRepository>,
}

impl Default for CatalogSettings {
    fn default() -> Self {
        Self {
            apps: PathBuf::from(DEFAULT_APPS_PATH),
            e2e_file: PathBuf::from(DEFAULT_E2E_FILE),
            common_values: PathBuf::from(DEFAULT_COMMON_VALUES_PATH),
            common_values_explicit: false,
            helm_repositories: Vec::new(),
        }
    }
}

/// Render settings read from `[render]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderSettings {
    /// The Helm executable used for every Helm command.
    pub helm: String,
    /// Optional namespace override for chart-only default renders.
    pub namespace: Option<String>,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            helm: DEFAULT_HELM_PROGRAM.to_owned(),
            namespace: None,
        }
    }
}

/// Errors while reading the minimal repository configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// The manifest could not be read.
    #[error("failed to read {path}: {source}")]
    Io {
        /// The manifest path.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The manifest TOML could not be parsed.
    #[error("failed to parse {path}: {source}")]
    Parse {
        /// The manifest path.
        path: PathBuf,
        /// The TOML parse error.
        #[source]
        source: toml::de::Error,
    },
    /// A configured path is not relative to the repository root.
    #[error("invalid {field} path {path:?}: {reason}")]
    InvalidPath {
        /// The setting name.
        field: &'static str,
        /// The rejected path.
        path: PathBuf,
        /// The normalization failure.
        reason: String,
    },
    /// A configured value is invalid.
    #[error("invalid setting {field}: {message}")]
    InvalidSetting {
        /// The setting name.
        field: &'static str,
        /// The problem.
        message: String,
    },
}

/// Raw TOML shape; unknown fields are deliberately ignored.
#[derive(Debug, Default, Deserialize)]
struct RawConfig {
    #[serde(default)]
    catalog: Option<RawCatalog>,
    #[serde(default)]
    render: RawRender,
}

#[derive(Debug, Default, Deserialize)]
struct RawCatalog {
    #[serde(default)]
    apps: Option<PathBuf>,
    #[serde(default)]
    e2e: Option<PathBuf>,
    #[serde(default)]
    e2e_file: Option<PathBuf>,
    #[serde(default)]
    common_values: Option<PathBuf>,
    #[serde(default)]
    helm_repositories: Vec<RawHelmRepository>,
}

#[derive(Debug, Deserialize)]
struct RawHelmRepository {
    name: String,
    url: String,
}

#[derive(Debug, Default, Deserialize)]
struct RawRender {
    #[serde(default)]
    helm: Option<String>,
    #[serde(default)]
    namespace: Option<String>,
}

impl RepoConfig {
    /// Loads the minimal configuration from `root/astrarium.toml`.
    ///
    /// A missing manifest returns the repository defaults. Unknown tables and
    /// fields are ignored.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] when the manifest cannot be read or parsed, or
    /// when a configured path or setting is invalid.
    pub fn load(root: &Path) -> Result<Self, ConfigError> {
        let path = root.join("astrarium.toml");
        let source = match std::fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => return Err(ConfigError::Io { path, source }),
        };
        Self::from_toml_str(&source, &path)
    }

    /// Parses the minimal configuration from a TOML string.
    ///
    /// `path` is only used for parse error context.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] when the TOML cannot be parsed, or when a
    /// configured path or setting is invalid.
    pub fn from_toml_str(source: &str, path: &Path) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(source).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        let Some(catalog) = raw.catalog else {
            return Ok(Self {
                catalog: CatalogSettings::default(),
                render: resolve_render(raw.render)?,
            });
        };
        let e2e_file = resolve_e2e_file(catalog.e2e.as_deref(), catalog.e2e_file.as_deref())?;
        let apps = normalize_config_path(
            "catalog.apps",
            catalog
                .apps
                .as_deref()
                .unwrap_or_else(|| Path::new(DEFAULT_APPS_PATH)),
        )?;
        let common_values_explicit = catalog.common_values.is_some();
        let common_values = normalize_config_path(
            "catalog.common_values",
            catalog
                .common_values
                .as_deref()
                .unwrap_or_else(|| Path::new(DEFAULT_COMMON_VALUES_PATH)),
        )?;
        let mut helm_repositories = Vec::with_capacity(catalog.helm_repositories.len());
        let mut repository_names = BTreeSet::new();
        for repository in catalog.helm_repositories {
            if repository.name.trim().is_empty() || repository.url.trim().is_empty() {
                return Err(ConfigError::InvalidSetting {
                    field: "catalog.helm_repositories",
                    message: "entries need a non-empty name and url".to_owned(),
                });
            }
            if !repository_names.insert(repository.name.clone()) {
                return Err(ConfigError::InvalidSetting {
                    field: "catalog.helm_repositories",
                    message: format!("duplicate repository name {:?}", repository.name),
                });
            }
            if repository.url.chars().any(char::is_whitespace) {
                return Err(ConfigError::InvalidSetting {
                    field: "catalog.helm_repositories",
                    message: format!(
                        "repository {:?} url {:?} must not contain whitespace",
                        repository.name, repository.url
                    ),
                });
            }
            let url = Url::parse(&repository.url).map_err(|error| ConfigError::InvalidSetting {
                field: "catalog.helm_repositories",
                message: format!(
                    "repository {:?} url {:?} is not a URL: {error}",
                    repository.name, repository.url
                ),
            })?;
            if !matches!(url.scheme(), "http" | "https" | "oci") || url.host_str().is_none() {
                return Err(ConfigError::InvalidSetting {
                    field: "catalog.helm_repositories",
                    message: format!(
                        "repository {:?} must be an http(s) or oci URL with a host, not {:?}",
                        repository.name, repository.url
                    ),
                });
            }
            helm_repositories.push(HelmRepository {
                name: repository.name,
                url: repository.url,
            });
        }
        Ok(Self {
            catalog: CatalogSettings {
                apps,
                e2e_file,
                common_values,
                common_values_explicit,
                helm_repositories,
            },
            render: resolve_render(raw.render)?,
        })
    }
}

fn resolve_e2e_file(
    legacy: Option<&Path>,
    e2e_file: Option<&Path>,
) -> Result<PathBuf, ConfigError> {
    match (legacy, e2e_file) {
        (Some(_), Some(_)) => Err(ConfigError::InvalidSetting {
            field: "catalog.e2e_file",
            message: "catalog mode cannot set both [catalog].e2e and [catalog].e2e_file"
                .to_owned(),
        }),
        (Some(_), None) => Err(ConfigError::InvalidSetting {
            field: "catalog.e2e",
            message: "legacy [catalog].e2e is not supported by repo-check; use [catalog].e2e_file with chart-local metadata"
                .to_owned(),
        }),
        (None, None) => Err(ConfigError::InvalidSetting {
            field: "catalog.e2e_file",
            message:
                "catalog mode requires [catalog].e2e_file for chart-local e2e metadata"
                    .to_owned(),
        }),
        (None, Some(path)) => {
            validate_e2e_file_path(path)?;
            Ok(path.to_path_buf())
        }
    }
}

fn validate_e2e_file_path(path: &Path) -> Result<(), ConfigError> {
    let unsafe_path = path.is_absolute()
        || path.as_os_str().is_empty()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        });
    if unsafe_path {
        return Err(ConfigError::InvalidPath {
            field: "catalog.e2e_file",
            path: path.to_path_buf(),
            reason: "must be a relative path without parent or root components".to_owned(),
        });
    }
    Ok(())
}

fn resolve_render(raw: RawRender) -> Result<RenderSettings, ConfigError> {
    let helm = raw.helm.unwrap_or_else(|| DEFAULT_HELM_PROGRAM.to_owned());
    if helm.trim().is_empty() {
        return Err(ConfigError::InvalidSetting {
            field: "render.helm",
            message: "must not be empty".to_owned(),
        });
    }
    if let Some(namespace) = &raw.namespace {
        NamespaceName::new(namespace.clone()).map_err(|error| ConfigError::InvalidSetting {
            field: "render.namespace",
            message: format!("invalid namespace {namespace:?}: {error}"),
        })?;
    }
    Ok(RenderSettings {
        helm,
        namespace: raw.namespace,
    })
}

fn normalize_config_path(field: &'static str, path: &Path) -> Result<PathBuf, ConfigError> {
    paths::normalize_relative(path).map_err(|error| ConfigError::InvalidPath {
        field,
        path: path.to_path_buf(),
        reason: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        ConfigError, DEFAULT_APPS_PATH, DEFAULT_COMMON_VALUES_PATH, DEFAULT_E2E_FILE,
        DEFAULT_HELM_PROGRAM, RepoConfig,
    };

    #[test]
    fn missing_manifest_uses_repository_defaults() {
        let directory = tempfile::tempdir().expect("tempdir");
        let config = RepoConfig::load(directory.path()).expect("default config");
        assert_eq!(config.catalog.apps, PathBuf::from(DEFAULT_APPS_PATH));
        assert_eq!(config.catalog.e2e_file, PathBuf::from(DEFAULT_E2E_FILE));
        assert_eq!(
            config.catalog.common_values,
            PathBuf::from(DEFAULT_COMMON_VALUES_PATH)
        );
        assert!(!config.catalog.common_values_explicit);
        assert!(config.catalog.helm_repositories.is_empty());
        assert_eq!(config.render.helm, DEFAULT_HELM_PROGRAM);
        assert_eq!(config.render.namespace, None);
    }

    #[test]
    fn parses_explicit_values_and_ignores_unknown_fields() {
        let source = r"
[project]
name = 'repo'
unknown = true

[catalog]
apps = './custom/values.yaml'
e2e_file = 'custom/e2e.yaml'
common_values = 'custom/common.yaml'
extra_catalog_key = 'ignored'

[[catalog.helm_repositories]]
name = 'configured-repo'
url = 'https://charts.example.test'
extra_repo_key = 42

[render]
helm = '/opt/tools/helm'
namespace = 'custom-ns'
timeout = '10m'

[ignored]
key = 'value'
";
        let config = RepoConfig::from_toml_str(source, Path::new("astrarium.toml"))
            .expect("explicit config");
        assert_eq!(config.catalog.apps, PathBuf::from("custom/values.yaml"));
        assert_eq!(config.catalog.e2e_file, PathBuf::from("custom/e2e.yaml"));
        assert_eq!(
            config.catalog.common_values,
            PathBuf::from("custom/common.yaml")
        );
        assert!(config.catalog.common_values_explicit);
        assert_eq!(config.catalog.helm_repositories.len(), 1);
        assert_eq!(config.catalog.helm_repositories[0].name, "configured-repo");
        assert_eq!(
            config.catalog.helm_repositories[0].url,
            "https://charts.example.test"
        );
        assert_eq!(config.render.helm, "/opt/tools/helm");
        assert_eq!(config.render.namespace.as_deref(), Some("custom-ns"));
    }

    #[test]
    fn loads_the_real_repository_manifest() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        if !root.join("astrarium.toml").is_file() {
            return;
        }
        let config = RepoConfig::load(&root).expect("repository config");
        assert_eq!(config.catalog.apps, PathBuf::from("apps/values.yaml"));
        assert_eq!(config.catalog.e2e_file, PathBuf::from("tests/e2e.yaml"));
        assert_eq!(
            config.catalog.common_values,
            PathBuf::from("e2e/values-common.yaml")
        );
        assert!(config.catalog.common_values_explicit);
        assert_eq!(config.render.helm, "helm");
        assert_eq!(config.render.namespace, None);
        assert_eq!(
            config
                .catalog
                .helm_repositories
                .iter()
                .map(|repository| repository.name.as_str())
                .collect::<Vec<_>>(),
            vec!["quickwit", "vector"]
        );
    }

    #[test]
    fn rejects_invalid_configured_paths_and_settings() {
        let invalid_paths = [
            "apps = '/abs/values.yaml'\n",
            "apps = '../values.yaml'\n",
            "common_values = '../common.yaml'\n",
        ];
        for line in invalid_paths {
            let source = format!("[catalog]\ne2e_file = 'tests/e2e.yaml'\n{line}");
            let error = RepoConfig::from_toml_str(&source, Path::new("astrarium.toml"))
                .expect_err("invalid path");
            assert!(
                matches!(error, ConfigError::InvalidPath { .. }),
                "{error:?}"
            );
        }
        for path in [
            "''",
            "'../outside.yaml'",
            "'/tmp/outside.yaml'",
            "'tests/../e2e.yaml'",
        ] {
            let source = format!("[catalog]\ne2e_file = {path}\n");
            let error = RepoConfig::from_toml_str(&source, Path::new("astrarium.toml"))
                .expect_err("invalid e2e_file path");
            assert!(
                matches!(error, ConfigError::InvalidPath { field, .. } if field == "catalog.e2e_file"),
                "{path}: {error:?}"
            );
        }
        for source in [
            "[catalog]\ne2e = 'e2e.yaml'\ne2e_file = 'tests/e2e.yaml'\n",
            "[catalog]\ne2e = 'e2e.yaml'\n",
            "[catalog]\napps = 'apps/values.yaml'\n",
        ] {
            let error = RepoConfig::from_toml_str(source, Path::new("astrarium.toml"))
                .expect_err("invalid e2e source configuration");
            assert!(
                matches!(error, ConfigError::InvalidSetting { .. }),
                "{error:?}"
            );
        }
        let error =
            RepoConfig::from_toml_str("[render]\nhelm = ' '\n", Path::new("astrarium.toml"))
                .expect_err("empty helm");
        assert!(matches!(error, ConfigError::InvalidSetting { .. }));
        for source in [
            "[render]\nnamespace = '*'\n",
            "[render]\nnamespace = ''\n",
            "[render]\nnamespace = '  '\n",
            "[render]\nnamespace = 'BAD_NS'\n",
            "[render]\nnamespace = '-bad'\n",
        ] {
            let error = RepoConfig::from_toml_str(source, Path::new("astrarium.toml"))
                .expect_err("invalid namespace");
            assert!(
                matches!(error, ConfigError::InvalidSetting { .. }),
                "{error:?}"
            );
        }
        let error = RepoConfig::from_toml_str(
            "[[catalog.helm_repositories]]\nname = ''\nurl = 'https://example.test'\n",
            Path::new("astrarium.toml"),
        )
        .expect_err("empty repository name");
        assert!(matches!(error, ConfigError::InvalidSetting { .. }));
    }

    #[test]
    fn rejects_duplicate_and_invalid_helm_repositories() {
        for source in [
            "[catalog]\ne2e_file = 'tests/e2e.yaml'\n[[catalog.helm_repositories]]\nname = 'dup'\nurl = 'https://example.test'\n[[catalog.helm_repositories]]\nname = 'dup'\nurl = 'https://example.test'\n",
            "[catalog]\ne2e_file = 'tests/e2e.yaml'\n[[catalog.helm_repositories]]\nname = 'dup'\nurl = 'https://one.example.test'\n[[catalog.helm_repositories]]\nname = 'dup'\nurl = 'https://two.example.test'\n",
        ] {
            let error = RepoConfig::from_toml_str(source, Path::new("astrarium.toml"))
                .expect_err("duplicate repository");
            assert!(matches!(error, ConfigError::InvalidSetting { .. }));
            assert!(error.to_string().contains("duplicate"));
        }
        for url in [
            "not a url",
            "charts.example.test/foo",
            "/relative/charts",
            "https://",
            "ftp://example.test/charts",
            "oci:charts",
            " https://example.test",
            "https://example.test ",
            " oci://registry.example.test/charts ",
            "http://\tcharts.example.test",
        ] {
            let source = format!(
                "[catalog]\ne2e_file = 'tests/e2e.yaml'\n[[catalog.helm_repositories]]\nname = 'bad'\nurl = '{url}'\n"
            );
            let error = RepoConfig::from_toml_str(&source, Path::new("astrarium.toml"))
                .expect_err("invalid repository url");
            assert!(
                matches!(error, ConfigError::InvalidSetting { .. }),
                "{url}: {error:?}"
            );
        }
        let valid = r"
[catalog]
e2e_file = 'tests/e2e.yaml'

[[catalog.helm_repositories]]
name = 'http'
url = 'http://charts.example.test'

[[catalog.helm_repositories]]
name = 'https'
url = 'https://charts.example.test/path'

[[catalog.helm_repositories]]
name = 'oci'
url = 'oci://registry.example.test/charts'
";
        let config = RepoConfig::from_toml_str(valid, Path::new("astrarium.toml"))
            .expect("valid repository urls");
        assert_eq!(config.catalog.helm_repositories.len(), 3);
    }
}
