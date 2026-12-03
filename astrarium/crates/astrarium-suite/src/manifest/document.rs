//! The top-level `astrarium.toml` document and its path resolution.

use std::fs;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::app::AppSpec;
use super::catalog::{self, CatalogConfig};
use super::config::{
    ArgoCdConfig, ClusterConfig, HelmRepository, ProjectConfig, RegistryConfig, RenderConfig,
    TelemetryConfig,
};
use super::error::ManifestError;
use super::paths::normalize_lexically;
use super::project::{NamespaceSpec, ProjectSpec};

/// The top-level `astrarium.toml` document.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Suite-wide settings.
    pub project: ProjectConfig,
    /// The kind cluster used for this run.
    #[serde(default)]
    pub cluster: ClusterConfig,
    /// Argo CD installation and project settings.
    #[serde(default)]
    pub argocd: ArgoCdConfig,
    /// Renderer and external-tool settings.
    #[serde(default)]
    pub render: RenderConfig,
    /// OpenTelemetry export settings.
    #[serde(default)]
    pub telemetry: TelemetryConfig,
    /// Pull-through registry mirrors for kind nodes.
    #[serde(default)]
    pub registry: RegistryConfig,
    /// Opt into the read-only YAML catalogue adapter.
    ///
    /// When present, the referenced catalogues populate the project,
    /// namespace, application and Helm repository lists, and the configured
    /// catalogue paths are added to [`ProjectConfig::shared_paths`] unless
    /// already listed. Those native lists must be empty.
    ///
    /// The field is accepted when parsing but never written back: a loaded
    /// manifest has already been converted to its native form, so serializing
    /// it emits only `[[projects]]`, `[[namespaces]]`, `[[apps]]` and
    /// `[[helm_repositories]]` entries and can be loaded again without
    /// re-entering catalogue mode.
    #[serde(default, skip_serializing)]
    pub catalog: Option<CatalogConfig>,
    /// Helm repositories that must be registered before dependency builds.
    #[serde(default)]
    pub helm_repositories: Vec<HelmRepository>,
    /// Argo CD projects created before applications.
    #[serde(default)]
    pub projects: Vec<ProjectSpec>,
    /// Kubernetes namespaces created before applications.
    #[serde(default)]
    pub namespaces: Vec<NamespaceSpec>,
    /// Applications in the suite.
    #[serde(default)]
    pub apps: Vec<AppSpec>,
    /// The path the manifest was loaded from, if any.
    #[serde(skip)]
    #[schemars(skip)]
    pub path: Option<PathBuf>,
}

impl Manifest {
    /// Loads and structurally validates a manifest from disk.
    ///
    /// Relative paths are resolved against the manifest's directory.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError`] when the file cannot be read, parsed or
    /// validated.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ManifestError> {
        let path = path.as_ref();
        let source = fs::read_to_string(path).map_err(|source| ManifestError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let mut manifest: Self =
            toml::from_str(&source).map_err(|source| ManifestError::Parse {
                path: path.to_path_buf(),
                source,
            })?;
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        manifest.path = Some(path.to_path_buf());
        manifest.absolute_root(base)?;
        manifest.populate_catalog()?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Parses and validates a manifest from a string.
    ///
    /// `base_dir` is used as the directory containing the manifest.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError`] when the TOML cannot be parsed or the manifest
    /// is invalid.
    pub fn from_toml_str(source: &str, base_dir: &Path) -> Result<Self, ManifestError> {
        let mut manifest: Self = toml::from_str(source).map_err(|source| ManifestError::Parse {
            path: PathBuf::from("<memory>"),
            source,
        })?;
        manifest.absolute_root(base_dir)?;
        manifest.populate_catalog()?;
        manifest.validate()?;
        Ok(manifest)
    }

    fn populate_catalog(&mut self) -> Result<(), ManifestError> {
        let Some(config) = self.catalog.clone() else {
            return Ok(());
        };
        if !self.projects.is_empty()
            || !self.namespaces.is_empty()
            || !self.apps.is_empty()
            || !self.helm_repositories.is_empty()
        {
            return Err(ManifestError::invalid(
                "catalog mode cannot be combined with native [[projects]], [[namespaces]], [[apps]] or [[helm_repositories]] entries",
            ));
        }

        let apps_path = self.resolve_path(&config.apps)?;
        let e2e_path = self.resolve_path(&config.e2e)?;
        let suite = catalog::load(
            &self.project.root,
            &apps_path,
            &e2e_path,
            config.common_values.as_deref(),
        )?;
        self.projects = suite.projects;
        self.namespaces = suite.namespaces;
        self.apps = suite.apps;
        self.helm_repositories = suite.helm_repositories;

        // A change to a catalogue can change what any imported app renders,
        // so the configured catalogues are shared inputs. Keep them
        // repository-relative, like the rest of `project.shared_paths`.
        let catalog_paths = std::iter::once(config.apps.as_path())
            .chain(std::iter::once(config.e2e.as_path()))
            .chain(config.common_values.as_deref());
        for path in catalog_paths {
            if !self
                .project
                .shared_paths
                .iter()
                .any(|shared| shared.as_path() == path)
            {
                self.project.shared_paths.push(path.to_path_buf());
            }
        }
        Ok(())
    }

    fn absolute_root(&mut self, base_dir: &Path) -> Result<(), ManifestError> {
        let base = if base_dir.is_absolute() {
            base_dir.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|source| ManifestError::Read {
                    path: base_dir.to_path_buf(),
                    source,
                })?
                .join(base_dir)
        };
        self.project.root = normalize_lexically(&base.join(&self.project.root));
        Ok(())
    }

    /// Returns the app with the given name.
    #[must_use]
    pub fn app(&self, name: &str) -> Option<&AppSpec> {
        self.apps.iter().find(|app| app.name.as_str() == name)
    }

    /// Returns the project with the given name.
    #[must_use]
    pub fn project(&self, name: &str) -> Option<&ProjectSpec> {
        self.projects
            .iter()
            .find(|project| project.name.as_str() == name)
    }

    /// Returns the namespace with the given name.
    #[must_use]
    pub fn namespace(&self, name: &str) -> Option<&NamespaceSpec> {
        self.namespaces
            .iter()
            .find(|namespace| namespace.name.as_str() == name)
    }

    /// Resolves a repository-relative path and rejects escapes.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError::PathEscape`] when the path is absolute or
    /// contains too many parent components.
    pub fn resolve_path(&self, path: &Path) -> Result<PathBuf, ManifestError> {
        if path.is_absolute() {
            return Err(ManifestError::PathEscape {
                path: path.to_path_buf(),
            });
        }
        let joined = normalize_lexically(&self.project.root.join(path));
        if !joined.starts_with(&self.project.root) {
            return Err(ManifestError::PathEscape {
                path: path.to_path_buf(),
            });
        }
        Ok(joined)
    }

    /// Resolves a path that may be absolute, such as a generated kubeconfig.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError::PathEscape`] when a relative path escapes the
    /// project root.
    pub fn resolve_output_path(&self, path: &Path) -> Result<PathBuf, ManifestError> {
        if path.is_absolute() {
            Ok(path.to_path_buf())
        } else {
            self.resolve_path(path)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::super::app::RendererKind;
    use super::super::error::ManifestError;
    use super::super::test_support;
    use super::*;

    #[test]
    fn parses_minimal_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let manifest =
            Manifest::from_toml_str(&test_support::base_manifest(""), dir.path()).unwrap();
        assert_eq!(manifest.project.name, "test");
        assert_eq!(manifest.apps.len(), 1);
        assert_eq!(manifest.apps[0].renderer, RendererKind::Helm);
        assert_eq!(manifest.apps[0].sync_policy.retry_limit, 20);
    }

    #[test]
    fn rejects_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let source =
            test_support::base_manifest("").replace("[project]", "[project]\nunknown = true");
        let error = Manifest::from_toml_str(&source, dir.path()).unwrap_err();
        assert!(matches!(error, ManifestError::Parse { .. }));
    }

    #[test]
    fn rejects_path_escape() {
        let dir = tempfile::tempdir().unwrap();
        let manifest =
            Manifest::from_toml_str(&test_support::base_manifest(""), dir.path()).unwrap();
        let error = manifest.resolve_path(Path::new("../outside")).unwrap_err();
        assert!(matches!(error, ManifestError::PathEscape { .. }));
    }

    #[test]
    fn resolves_output_paths_with_and_without_a_root() {
        let dir = tempfile::tempdir().unwrap();
        let manifest =
            Manifest::from_toml_str(&test_support::base_manifest(""), dir.path()).unwrap();
        assert_eq!(
            manifest
                .resolve_output_path(Path::new(".astrarium/kubeconfig"))
                .unwrap(),
            manifest.project.root.join(".astrarium/kubeconfig")
        );
        assert_eq!(
            manifest
                .resolve_output_path(Path::new("/tmp/kubeconfig"))
                .unwrap(),
            PathBuf::from("/tmp/kubeconfig")
        );
    }
}
