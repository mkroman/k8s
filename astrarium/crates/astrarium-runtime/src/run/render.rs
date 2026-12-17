//! Chart rendering and local chart repository serving.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use tracing::{info, warn};

use astrarium_render::{
    ChartRenderer, HelmHome, HttpChartRepository, RenderRequest, RenderedApp, Renderers,
    ServedChartRepository,
};
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan::Plan;
use astrarium_toolchain::command::CommandRunner;

use super::error::RunError;

/// Renders every planned app and serves the packaged charts.
pub(super) async fn render_and_serve(
    manifest: &Manifest,
    plan: &Plan,
    work_dir: &Path,
    runner: Arc<dyn CommandRunner>,
) -> Result<(Vec<RenderedApp>, ServedChartRepository), RunError> {
    let render_result = render_apps(manifest, plan, work_dir, runner.clone()).await;
    let rendered = match render_result {
        Ok(rendered) => rendered,
        Err(error) => {
            warn!(%error, "rendering failed; keeping the cluster");
            return Err(error);
        }
    };

    let charts_dir = work_dir.join("charts");
    let repository = HttpChartRepository::for_manifest(runner, manifest);
    let served = match repository.serve(charts_dir).await {
        Ok(served) => served,
        Err(error) => {
            warn!(%error, "chart repository failed; keeping the cluster");
            return Err(error.into());
        }
    };
    info!(url = %served.url, "serving the local chart repository");
    Ok((rendered, served))
}

async fn render_apps(
    manifest: &Manifest,
    plan: &Plan,
    work_dir: &Path,
    runner: Arc<dyn CommandRunner>,
) -> Result<Vec<RenderedApp>, RunError> {
    use futures::{StreamExt as _, TryStreamExt as _};

    let charts = work_dir.join("charts");
    if charts.exists() {
        fs::remove_dir_all(&charts).map_err(|source| RunError::io(&charts, source))?;
    }
    fs::create_dir_all(&charts).map_err(|source| RunError::io(&charts, source))?;

    let renderers = Renderers::new(runner).with_helm_home(HelmHome::temporary()?);
    let requests = plan
        .apps
        .iter()
        .map(|planned| {
            let app = manifest
                .app(planned.name.as_str())
                .ok_or_else(|| RunError::MissingApp(planned.name.to_string()))?;
            RenderRequest::from_manifest(manifest, app, charts.clone()).map_err(RunError::from)
        })
        .collect::<Result<Vec<_>, _>>()?;

    let rendered = futures::stream::iter(requests)
        .map(|request| renderers.render(request))
        .buffer_unordered(4)
        .try_collect::<Vec<_>>()
        .await?;
    Ok(rendered)
}
