//! End-to-end suite orchestration.
//!
//! A run creates a kind cluster, installs Argo CD, renders every selected app
//! into a temporary Helm chart repository, creates the namespaces, projects and
//! Applications directly, waits for each Application in dependency order, runs
//! the generic post-sync checks, and writes diagnostics when something fails.
//!
//! The root module owns the pipeline and re-exports the options, report and
//! error types. Those types live in `options`, `report` and `error`; environment
//! setup, rendering, resource application and per-app execution live in their
//! own stage leaves alongside the waits, cold-start preparation and failure
//! diagnostics.

mod app;
mod apply;
mod cold_start;
mod environment;
mod error;
mod failure;
mod options;
mod render;
mod report;
mod wait;

#[cfg(test)]
pub(crate) mod testing;

pub use error::RunError;
pub use options::{ClusterMode, RunOptions};
pub use report::{AppRunResult, RunReport};

use std::collections::BTreeMap;
use std::sync::Arc;

use tracing::warn;

use astrarium_render::RenderedApp;
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan::Plan;
use astrarium_toolchain::command::CommandRunner;

use environment::Environment;
use failure::FailureContext;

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

    let (rendered, served) = render::render_and_serve(manifest, plan, &work_dir, runner).await?;

    if let Err(error) =
        apply::apply_namespaces_and_projects(manifest, plan, &kube, &served.url).await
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
        let result = app::run_app(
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
