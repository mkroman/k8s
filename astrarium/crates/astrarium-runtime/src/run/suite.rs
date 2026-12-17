//! Suite run pipeline.

use std::collections::BTreeMap;
use std::sync::Arc;

use tracing::warn;

use astrarium_render::RenderedApp;
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan::Plan;
use astrarium_toolchain::command::CommandRunner;

use super::environment;
use super::environment::Environment;
use super::error::RunError;
use super::failure::FailureContext;
use super::options::RunOptions;
use super::report::RunReport;

/// Runs the selected suite.
///
/// # Errors
///
/// Returns [`RunError`] when the cluster, Argo CD installation, rendering,
/// Argo CD resources, an app wait, or a probe fails. The cluster is kept on
/// failure so diagnostics can be inspected.
pub async fn run_suite(
    manifest: &Manifest,
    plan: &Plan,
    options: RunOptions,
    runner: Arc<dyn CommandRunner>,
    clock: Arc<dyn Clock>,
) -> Result<RunReport, RunError> {
    let root = manifest.project.root.clone();
    let cluster_name = manifest.cluster.name.clone();
    let work_dir = root.join(".astrarium/clusters").join(cluster_name.as_str());

    let Environment {
        cluster,
        handle,
        kube,
    } = environment::create_environment(
        manifest,
        plan,
        &options,
        runner.clone(),
        clock.as_ref(),
        &work_dir,
    )
    .await?;

    let (rendered, served) =
        super::render::render_and_serve(manifest, plan, &work_dir, runner).await?;

    if let Err(error) =
        super::apply::apply_namespaces_and_projects(manifest, plan, &kube, &served.url).await
    {
        served.shutdown();
        warn!(%error, "applying Argo CD namespaces and projects failed; keeping the cluster");
        return Err(error);
    }

    let failure = FailureContext {
        kube: &kube,
        manifest,
        plan,
        run_id: &options.run_id,
        cluster: &handle,
        repository: &served,
    };

    let rendered_by_name: BTreeMap<&str, &RenderedApp> = rendered
        .iter()
        .map(|rendered| (rendered.app.as_str(), rendered))
        .collect();
    let mut results = Vec::with_capacity(plan.apps.len());
    for planned in &plan.apps {
        let app = manifest
            .app(planned.name.as_str())
            .ok_or_else(|| RunError::MissingApp(planned.name.to_string()))?;
        let rendered = rendered_by_name
            .get(app.name.as_str())
            .ok_or_else(|| RunError::MissingChart(app.name.clone()))?;
        let result = super::app::run_app(
            &failure,
            app,
            rendered,
            &results,
            &options.run_id,
            options.fast_fail,
            clock.as_ref(),
        )
        .await?;
        results.push(result);
    }

    served.shutdown();
    cluster
        .cleanup(&handle, options.cluster.keeps_cluster())
        .await?;

    Ok(RunReport {
        cluster: handle.name,
        apps: results,
        kept_cluster: options.cluster.keeps_cluster() || !handle.created,
        diagnostics: None,
    })
}
