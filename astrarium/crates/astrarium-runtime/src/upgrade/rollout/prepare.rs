//! Chart rendering and values preparation for a rollout.

use std::path::PathBuf;
use std::sync::Arc;

use tempfile::{Builder, TempDir};

use astrarium_render::{HelmHome, HelmRenderer, RenderRequest};
use astrarium_suite::NamespaceName;

use super::{Rollout, RolloutTarget};
use crate::upgrade::error::UpgradeError;
use crate::upgrade::names;

/// The rendered charts and values files for one rollout.
pub(super) struct PreparedRollout {
    pub(super) _work: TempDir,
    pub(super) chart: String,
    pub(super) baseline_values_path: PathBuf,
    pub(super) current_values_path: PathBuf,
}

/// Renders the pinned baseline and the current chart.
pub(super) async fn prepare(
    rollout: &Rollout<'_>,
    target: &RolloutTarget,
) -> Result<PreparedRollout, UpgradeError> {
    use astrarium_render::ChartRenderer;

    let work = Builder::new()
        .prefix("astrarium-upgrade-")
        .tempdir()
        .map_err(|source| UpgradeError::io(std::env::temp_dir(), source))?;
    let output_dir = work.path().join("charts");
    let base_request = RenderRequest::from_manifest(rollout.manifest, rollout.app, output_dir)?;
    let mut baseline_request = base_request.clone();
    baseline_request.namespace = NamespaceName::new(target.namespace.clone())?;
    baseline_request.release_name = target.release.clone();
    baseline_request.values.inline_values =
        names::disable_e2e(baseline_request.values.inline_values.clone());
    baseline_request.values.values_files.extend(
        rollout
            .upgrade
            .from_values
            .iter()
            .map(|path| {
                rollout
                    .manifest
                    .resolve_path(&rollout.app.source.join(path))
            })
            .collect::<Result<Vec<_>, _>>()?,
    );

    let mut current_request = base_request;
    current_request.namespace = NamespaceName::new(target.namespace.clone())?;
    current_request.release_name = target.release.clone();
    current_request.values.inline_values = names::disable_e2e(current_request.values.inline_values);

    let renderer = HelmRenderer::new(Arc::clone(&rollout.runner))
        .with_home(HelmHome::temporary_in(work.path())?);
    let baseline = renderer.render(baseline_request).await?;
    let current = renderer.render(current_request).await?;
    if baseline.content_hash == current.content_hash {
        return Err(UpgradeError::Check(
            "upgrade.from_values did not change the rendered chart or values; the test would not exercise an upgrade".to_owned(),
        ));
    }

    let baseline_values_path = work.path().join("values-baseline.json");
    let current_values_path = work.path().join("values-current.json");
    names::write_values(&baseline_values_path, &baseline.values)?;
    names::write_values(&current_values_path, &current.values)?;

    Ok(PreparedRollout {
        _work: work,
        chart: current.chart_path.display().to_string(),
        baseline_values_path,
        current_values_path,
    })
}
