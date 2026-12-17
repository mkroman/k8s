//! Fresh image resolution from an app's kind values.

use serde_json::Value;

use astrarium_suite::manifest::{AppSpec, Manifest};

use super::super::error::RunError;

/// Reads the app's `values-kind.yaml` and returns its configured
/// `e2e.pullImage`.
pub(super) fn fresh_image(manifest: &Manifest, app: &AppSpec) -> Result<String, RunError> {
    let path = manifest.resolve_path(&app.source.join("values-kind.yaml"))?;
    let source = std::fs::read_to_string(&path).map_err(|source| RunError::io(&path, source))?;
    let value: Value = yaml_serde::from_str(&source)
        .map_err(|error| RunError::Config(format!("invalid {}: {error}", path.display())))?;
    value
        .pointer("/e2e/pullImage")
        .and_then(Value::as_str)
        .filter(|image| !image.trim().is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            RunError::Config(format!(
                "app {} requires a fresh image but {} has no e2e.pullImage",
                app.name,
                path.display()
            ))
        })
}
