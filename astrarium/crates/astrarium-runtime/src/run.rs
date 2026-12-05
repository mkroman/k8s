//! End-to-end suite orchestration.
//!
//! A run creates a kind cluster, installs Argo CD, renders every selected app
//! into a temporary Helm chart repository, creates the namespaces, projects and
//! Applications directly, waits for each Application in dependency order, runs
//! the generic post-sync checks, and writes diagnostics when something fails.
//!
//! The root module owns the pipeline and re-exports the options, report and
//! error types. Those types live in `options`, `report` and `error`; the waits,
//! cold-start preparation and failure diagnostics live in their own leaves.

mod cold_start;
mod error;
mod failure;
mod options;
mod report;
mod wait;

#[cfg(test)]
pub(crate) mod testing;

pub use error::RunError;
pub use options::{ClusterMode, RunOptions};
pub use report::{AppRunResult, RunReport};

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{StreamExt as _, TryStreamExt as _};
use tracing::{Instrument as _, info, warn};

use astrarium_kube::argocd::{
    PublishedChart, app_project, application_for_manifest, apply_app_project, apply_application,
    apply_namespace, install_argo_cd,
};
use astrarium_kube::cluster::{ClusterHandle, ClusterOptions, KindCluster};
use astrarium_kube::kube::{ApplyOptions, KubeApi, KubeClient};
use astrarium_render::{
    ChartRenderer, ChartRepositoryServer, HelmHome, HttpChartRepository, RenderRequest,
    RenderedApp, Renderers, ServedChartRepository,
};
use astrarium_suite::NamespaceName;
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::{AppSpec, Manifest};
use astrarium_suite::plan::Plan;
use astrarium_toolchain::command::CommandRunner;

use astrarium_observability::telemetry::{RunResult, record_task_result, task_span};

use cold_start::prepare_cold_start_apps;
use failure::{AppFailureKind, FailureContext};
use wait::{wait_for_application, wait_for_cluster_crds, wait_for_probe};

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

    let (cluster, handle, kube) = create_environment(
        manifest,
        plan,
        &options,
        runner.clone(),
        clock.as_ref(),
        &work_dir,
    )
    .await?;

    let (rendered, served) = render_and_serve(manifest, plan, &work_dir, runner).await?;

    if let Err(error) = apply_namespaces_and_projects(manifest, plan, &kube, &served.url).await {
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
        let result = run_app(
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

/// Creates the kind cluster, installs Argo CD and prepares cold-start apps.
async fn create_environment(
    manifest: &Manifest,
    plan: &Plan,
    options: &RunOptions,
    runner: Arc<dyn CommandRunner>,
    clock: &dyn Clock,
    work_dir: &Path,
) -> Result<
    (
        KindCluster<Arc<dyn CommandRunner>>,
        ClusterHandle,
        KubeClient,
    ),
    RunError,
> {
    fs::create_dir_all(work_dir).map_err(|source| RunError::io(work_dir, source))?;
    let kind_config = manifest
        .cluster
        .kind_config
        .as_ref()
        .map(|path| manifest.resolve_path(path))
        .transpose()?;
    let kubeconfig = manifest.resolve_output_path(&manifest.cluster.kubeconfig)?;

    let cluster = KindCluster::new(runner.clone());
    let handle = cluster
        .create_cluster(ClusterOptions {
            name: manifest.cluster.name.clone(),
            kind_config,
            kubeconfig: kubeconfig.clone(),
            node_image: manifest.cluster.node_image.clone(),
            reuse: options.cluster.reuse(),
            registry_enabled: manifest.registry.enabled,
            registry_host: Some(manifest.registry.host.clone()),
            mirrors: manifest.registry.mirrors.clone(),
            work_dir: work_dir.to_path_buf(),
        })
        .await?;

    info!(
        cluster = %handle.name,
        kubeconfig = %handle.kubeconfig.display(),
        "cluster is ready"
    );

    let kube = KubeClient::from_kubeconfig(&handle.kubeconfig).await?;

    if let Err(error) = install_argo_cd(runner.as_ref(), &kube, manifest, clock).await {
        warn!(%error, "Argo CD installation failed; keeping the cluster");
        return Err(error.into());
    }

    if let Err(error) = prepare_cold_start_apps(manifest, plan, &handle, &kube, clock).await {
        warn!(%error, "cold-start preparation failed; keeping the cluster");
        return Err(error);
    }

    Ok((cluster, handle, kube))
}

/// Renders every planned app and serves the packaged charts.
async fn render_and_serve(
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

/// Applies one app and waits for its Application and post-sync checks.
async fn run_app(
    failure: &FailureContext<'_>,
    app: &AppSpec,
    rendered: &RenderedApp,
    results: &[AppRunResult],
    run_id: &str,
    fast_fail: bool,
    clock: &dyn Clock,
) -> Result<AppRunResult, RunError> {
    let manifest = failure.manifest;
    let chart = PublishedChart::new(
        failure.repository.url.clone(),
        rendered.chart_name.clone(),
        rendered.chart_version.clone(),
        rendered.values.clone(),
    );
    let resource = application_for_manifest(
        manifest,
        app,
        &chart,
        manifest.argocd.namespace.as_str(),
        &manifest.argocd.server,
    )?;
    if let Err(error) = apply_application(failure.kube, &resource, ApplyOptions::default()).await {
        failure.repository.shutdown();
        warn!(cluster = %failure.cluster.name, kubeconfig = %failure.cluster.kubeconfig.display(), %error, "applying the Application failed; keeping the cluster");
        return Err(error.into());
    }
    let timeout = app
        .timeout_seconds
        .map_or_else(|| manifest.render.timeout.get(), Duration::from_secs);
    let span = task_span(
        "wait application",
        &format!("{run_id}/{}", app.name),
        Some(app.name.as_str()),
        "app.wait",
    );
    let started = Instant::now();
    let wait = match wait_for_application(
        failure.kube,
        manifest.argocd.namespace.as_str(),
        app,
        &rendered.chart_version.to_string(),
        timeout,
        fast_fail,
        clock,
    )
    .instrument(span.clone())
    .await
    {
        Ok(()) => {
            // A dependency's CRDs may become Established just after its
            // Application reports Healthy. Wait before applying a dependent
            // that may need those CRDs.
            wait_for_cluster_crds(failure.kube, clock).await
        }
        Err(message) => Err(message),
    };

    if let Err(message) = wait {
        return Err(failure
            .report(AppFailureKind::Wait, &span, results, app, message)
            .await);
    }
    record_task_result(&span, RunResult::Success);

    let probe_span = task_span(
        "run probe",
        &format!("{run_id}/{}", app.name),
        Some(app.name.as_str()),
        "app.probe",
    );
    let probe = wait_for_probe(failure.kube, app, clock)
        .instrument(probe_span.clone())
        .await;
    let probe = match probe {
        Ok(probe) => probe,
        Err(message) => {
            return Err(failure
                .report(AppFailureKind::Probe, &probe_span, results, app, message)
                .await);
        }
    };
    record_task_result(&probe_span, RunResult::Success);

    Ok(AppRunResult {
        app: app.name.clone(),
        result: RunResult::Success,
        duration: started.elapsed(),
        probe: Some(probe),
    })
}

async fn render_apps(
    manifest: &Manifest,
    plan: &Plan,
    work_dir: &Path,
    runner: Arc<dyn CommandRunner>,
) -> Result<Vec<RenderedApp>, RunError> {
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

async fn apply_namespaces_and_projects(
    manifest: &Manifest,
    plan: &Plan,
    kube: &dyn KubeApi,
    repository_url: &str,
) -> Result<(), RunError> {
    let argocd_namespace = manifest.argocd.namespace.as_str();
    let mut namespaces = BTreeSet::new();
    let mut projects = BTreeSet::new();
    for planned in &plan.apps {
        let app = manifest
            .app(planned.name.as_str())
            .ok_or_else(|| RunError::MissingApp(planned.name.to_string()))?;
        namespaces.insert(app.namespace.clone());
        let project_name = app.project_name()?;
        projects.insert(project_name.clone());
        if let Some(project) = manifest.project(project_name.as_str()) {
            for destination in &project.destinations {
                if destination.namespace != "*" {
                    namespaces.insert(NamespaceName::new(destination.namespace.clone())?);
                }
            }
        }
    }

    for namespace in namespaces {
        let spec = manifest
            .namespace(namespace.as_str())
            .ok_or_else(|| RunError::MissingNamespace(namespace.to_string()))?;
        apply_namespace(kube, spec, ApplyOptions::default()).await?;
    }

    for project_name in projects {
        let project = manifest
            .project(project_name.as_str())
            .ok_or_else(|| RunError::MissingProject(project_name.clone()))?;
        let resource = app_project(
            project,
            argocd_namespace,
            repository_url,
            &manifest.argocd.server,
        );
        apply_app_project(kube, &resource, ApplyOptions::default()).await?;
    }

    Ok(())
}
