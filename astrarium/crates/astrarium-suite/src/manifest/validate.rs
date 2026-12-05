//! Semantic validation of the native manifest.

use std::collections::HashSet;
use std::path::Path;

use super::{Manifest, ManifestError, RendererKind};
use crate::AppName;

impl Manifest {
    /// Validates names, references, dependency cycles and registry settings.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError`] for the first validation failure.
    pub fn validate(&self) -> Result<(), ManifestError> {
        self.validate_project()?;
        let project_names = self.validate_projects()?;
        let namespace_names = self.validate_namespaces()?;
        self.validate_apps(&project_names, &namespace_names)?;
        self.validate_dependencies()?;
        self.validate_registry()?;
        self.validate_telemetry()?;
        self.validate_helm_repositories()?;
        Ok(())
    }

    fn validate_project(&self) -> Result<(), ManifestError> {
        if self.project.name.trim().is_empty() {
            return Err(ManifestError::invalid("project.name must not be empty"));
        }
        if self.project.base_branch.trim().is_empty() {
            return Err(ManifestError::invalid(
                "project.base_branch must not be empty",
            ));
        }
        for shared in &self.project.shared_paths {
            if shared.as_os_str().is_empty() {
                return Err(ManifestError::invalid(
                    "project.shared_paths entries must not be empty",
                ));
            }
            self.resolve_path(shared)?;
        }
        Ok(())
    }

    fn validate_projects(&self) -> Result<HashSet<&str>, ManifestError> {
        let mut project_names = HashSet::new();
        for project in &self.projects {
            if !project_names.insert(project.name.as_str()) {
                return Err(ManifestError::Duplicate {
                    kind: "project",
                    name: project.name.to_string(),
                });
            }
            for destination in &project.destinations {
                if destination.server.is_some() && destination.name.is_some() {
                    return Err(ManifestError::invalid(format!(
                        "project {} destination sets both server and name",
                        project.name
                    )));
                }
            }
        }
        Ok(project_names)
    }

    fn validate_namespaces(&self) -> Result<HashSet<&str>, ManifestError> {
        let mut namespace_names = HashSet::new();
        for namespace in &self.namespaces {
            if !namespace_names.insert(namespace.name.as_str()) {
                return Err(ManifestError::Duplicate {
                    kind: "namespace",
                    name: namespace.name.to_string(),
                });
            }
        }
        Ok(namespace_names)
    }

    fn validate_apps(
        &self,
        project_names: &HashSet<&str>,
        namespace_names: &HashSet<&str>,
    ) -> Result<(), ManifestError> {
        let mut app_names = HashSet::new();
        for app in &self.apps {
            if !app_names.insert(app.name.as_str()) {
                return Err(ManifestError::Duplicate {
                    kind: "app",
                    name: app.name.to_string(),
                });
            }

            self.resolve_path(&app.source)?;
            for watch in &app.watch {
                if watch.as_os_str().is_empty() {
                    return Err(ManifestError::invalid(format!(
                        "app {} watch entries must not be empty",
                        app.name
                    )));
                }
                self.resolve_path(watch)?;
            }
            for values in &app.values {
                self.resolve_path(&app.source.join(values))?;
            }
            if let Some(common) = &app.common_values {
                self.resolve_path(common)?;
            }
            if let Some(upgrade) = &app.upgrade {
                for values in &upgrade.from_values {
                    self.resolve_path(&app.source.join(values))?;
                }
            }
            for requirement in &app.requires {
                if !app_names.contains(requirement.as_str())
                    && !self
                        .apps
                        .iter()
                        .any(|candidate| candidate.name == *requirement)
                {
                    return Err(ManifestError::Unknown {
                        kind: "app",
                        name: requirement.to_string(),
                        context: format!("app {}", app.name),
                    });
                }
            }

            let project = app.project_name()?;
            if !project_names.contains(project.as_str()) {
                return Err(ManifestError::Unknown {
                    kind: "project",
                    name: project.to_string(),
                    context: format!("app {}", app.name),
                });
            }
            if !namespace_names.contains(app.namespace.as_str()) {
                return Err(ManifestError::Unknown {
                    kind: "namespace",
                    name: app.namespace.to_string(),
                    context: format!("app {}", app.name),
                });
            }

            if app.stale_probe_resources.as_ref().is_some_and(|stale| {
                stale.resource_names.is_empty() && stale.pod_label_selectors.is_empty()
            }) {
                return Err(ManifestError::invalid(format!(
                    "app {} stale_probe_resources must list resource_names or pod_label_selectors",
                    app.name
                )));
            }
        }
        Ok(())
    }

    fn validate_dependencies(&self) -> Result<(), ManifestError> {
        // Every requires edge must point at an app declared before validation
        // completes; the duplicate check above also catches duplicate targets.
        let all: Vec<AppName> = self.apps.iter().map(|app| app.name.clone()).collect();
        self.dependency_order(&all)?;
        Ok(())
    }

    fn validate_registry(&self) -> Result<(), ManifestError> {
        if self.registry.enabled {
            for mirror in &self.registry.mirrors {
                if mirror.upstream.trim().is_empty() {
                    return Err(ManifestError::invalid(
                        "registry mirror upstream must not be empty",
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_telemetry(&self) -> Result<(), ManifestError> {
        if self.telemetry.enabled {
            url::Url::parse(&self.telemetry.otlp_endpoint).map_err(|error| {
                ManifestError::invalid(format!(
                    "telemetry.otlp_endpoint {:?} is not a URL: {error}",
                    self.telemetry.otlp_endpoint
                ))
            })?;
        }
        Ok(())
    }

    fn validate_helm_repositories(&self) -> Result<(), ManifestError> {
        for repository in &self.helm_repositories {
            if repository.name.trim().is_empty() || repository.url.trim().is_empty() {
                return Err(ManifestError::invalid(
                    "helm_repositories entries need a name and url",
                ));
            }
            let url = url::Url::parse(&repository.url).map_err(|error| {
                ManifestError::invalid(format!(
                    "helm repository {:?} url {:?} is not a URL: {error}",
                    repository.name, repository.url
                ))
            })?;
            if !matches!(url.scheme(), "http" | "https" | "oci") || url.host_str().is_none() {
                return Err(ManifestError::invalid(format!(
                    "helm repository {:?} must be an http(s) or oci URL with a host, not {:?}",
                    repository.name, repository.url
                )));
            }
        }

        Ok(())
    }

    /// Checks that paths referenced by the manifest exist on disk.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError::MissingPath`] for the first missing path.
    pub fn validate_files(&self) -> Result<(), ManifestError> {
        if let Some(kind_config) = &self.cluster.kind_config {
            self.require_path(kind_config, "cluster.kind_config")?;
        }
        self.require_path(&self.argocd.install, "argocd.install")?;

        for app in &self.apps {
            self.require_path(&app.source, &format!("app {} source", app.name))?;
            if app.renderer == RendererKind::Helm {
                let chart = self.resolve_path(&app.source.join("Chart.yaml"))?;
                if !chart.is_file() {
                    return Err(ManifestError::MissingPath {
                        path: chart,
                        context: format!("app {} Helm chart", app.name),
                    });
                }
            }
            for values in &app.values {
                self.require_path(
                    &app.source.join(values),
                    &format!("app {} values", app.name),
                )?;
            }
            if let Some(common) = &app.common_values {
                self.require_path(common, &format!("app {} common_values", app.name))?;
            }
            if let Some(upgrade) = &app.upgrade {
                for values in &upgrade.from_values {
                    self.require_path(
                        &app.source.join(values),
                        &format!("app {} upgrade values", app.name),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn require_path(&self, path: &Path, context: &str) -> Result<(), ManifestError> {
        let resolved = self.resolve_path(path)?;
        if resolved.exists() {
            Ok(())
        } else {
            Err(ManifestError::MissingPath {
                path: resolved,
                context: context.to_owned(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::base_manifest;
    use super::super::{Manifest, ManifestError};

    #[test]
    fn validates_helm_repository_urls() {
        let dir = tempfile::tempdir().unwrap();
        for (url, expected) in [
            ("ftp://example.com/charts", "must be an http(s) or oci URL"),
            ("oci:charts", "must be an http(s) or oci URL"),
            ("not a url", "is not a URL"),
        ] {
            let source = format!(
                "{}\n[[helm_repositories]]\nname = \"test\"\nurl = \"{url}\"\n",
                base_manifest("")
            );
            let error = Manifest::from_toml_str(&source, dir.path()).unwrap_err();
            assert!(error.to_string().contains(expected), "{url}: {error}");
        }

        let source = format!(
            "{}\n[[helm_repositories]]\nname = \"test\"\nurl = \"oci://ghcr.io/example/charts\"\n",
            base_manifest("")
        );
        Manifest::from_toml_str(&source, dir.path()).unwrap();
    }

    #[test]
    fn rejects_unknown_project_and_namespace() {
        let dir = tempfile::tempdir().unwrap();
        let source = base_manifest("").replace(
            "namespace = \"alpha\"\nsource",
            "namespace = \"missing\"\nsource",
        );
        let error = Manifest::from_toml_str(&source, dir.path()).unwrap_err();
        assert!(matches!(error, ManifestError::Unknown { .. }), "{error:?}");
    }
}
