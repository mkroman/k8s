//! On-disk path validation for the native manifest.

use std::path::Path;

use super::super::{Manifest, ManifestError, RendererKind};

impl Manifest {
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
