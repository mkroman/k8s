//! End-to-end suite orchestration.
//!
//! A run creates a kind cluster, installs Argo CD, renders every selected app
//! into a temporary Helm chart repository, creates the namespaces, projects and
//! Applications directly, waits for each Application in dependency order, runs
//! the generic post-sync checks, and writes diagnostics when something fails.

mod cold_start;
mod failure;
mod wait;

#[cfg(test)]
pub(crate) mod testing;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{StreamExt as _, TryStreamExt as _};
use thiserror::Error;
use tracing::{Instrument as _, info, warn};

use astrarium_kube::argocd::{
    ArgoError, InstallError, PublishedChart, app_project, application_for_manifest,
    apply_app_project, apply_application, apply_namespace, install_argo_cd,
};
use astrarium_kube::cluster::{ClusterError, ClusterOptions, KindCluster};
use astrarium_kube::kube::{ApplyOptions, KubeApi, KubeClient, KubeError};
use astrarium_kube::probe::{ProbeError, ProbeOutcome};
use astrarium_render::{
    ChartRenderer, ChartRepositoryServer, HelmHome, HttpChartRepository, RenderError,
    RenderRequest, RenderedApp, Renderers,
};
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan::Plan;
use astrarium_suite::types::{AppName, ClusterName, NamespaceName, ProjectName, ValueError};
use astrarium_toolchain::command::CommandRunner;

use crate::diagnostics::DiagnosticsError;
use crate::telemetry::{ErrorType, RunResult, record_task_error, record_task_result, task_span};

use cold_start::prepare_cold_start_apps;
use failure::collect_diagnostics;
use wait::{wait_for_application, wait_for_cluster_crds, wait_for_probe};

/// Options for one suite run.
#[derive(Clone, Debug)]
pub struct RunOptions {
    /// Keep the cluster after a successful run.
    ///
    /// This is the run-level control: [`run_suite`] passes it to
    /// [`KindCluster::cleanup`], which never deletes a cluster this run reused.
    /// A manifest's `cluster.keep` is a command-line convenience that front ends
    /// fold into this field.
    pub keep_cluster: bool,
    /// Reuse an existing cluster instead of creating one.
    pub reuse_cluster: bool,
    /// Fail as soon as a pod is in a fatal crash loop.
    pub fast_fail: bool,
    /// The unique run ID, shared with telemetry and diagnostics.
    pub run_id: String,
}

/// The result of one app.
#[derive(Clone, Debug)]
pub struct AppRunResult {
    /// The app name.
    pub app: AppName,
    /// The app result.
    pub result: RunResult,
    /// How long the app took to become healthy.
    pub duration: Duration,
    /// The generic checks that passed.
    pub probe: Option<ProbeOutcome>,
}

/// A completed suite run.
#[derive(Clone, Debug)]
pub struct RunReport {
    /// The cluster name.
    pub cluster: ClusterName,
    /// Per-app results in dependency order.
    pub apps: Vec<AppRunResult>,
    /// Whether the cluster was left running.
    pub kept_cluster: bool,
    /// Diagnostics written for a failure.
    pub diagnostics: Option<PathBuf>,
}

impl RunReport {
    /// Renders a concise human-readable summary.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut output = format!("Astrarium run: {}\n", self.cluster);
        for app in &self.apps {
            output.push_str(&format!(
                "  {:<28} {:<10} {:>6.1}s\n",
                app.app.as_str(),
                app.result.as_str(),
                app.duration.as_secs_f64()
            ));
        }
        if self.kept_cluster {
            output.push_str("  cluster kept for inspection\n");
        }
        if let Some(diagnostics) = &self.diagnostics {
            output.push_str(&format!("  diagnostics: {}\n", diagnostics.display()));
        }
        output
    }
}

/// An error from the run orchestrator.
#[derive(Debug, Error)]
pub enum RunError {
    /// The cluster could not be created or deleted.
    #[error(transparent)]
    Cluster(#[from] ClusterError),
    /// A manifest path or reference is invalid.
    #[error(transparent)]
    Manifest(#[from] astrarium_suite::manifest::ManifestError),
    /// A chart could not be rendered.
    #[error(transparent)]
    Render(#[from] RenderError),
    /// Argo CD could not be installed.
    #[error(transparent)]
    Install(#[from] InstallError),
    /// An Argo CD resource could not be built or applied.
    #[error(transparent)]
    Argo(#[from] ArgoError),
    /// A Kubernetes API request failed.
    #[error(transparent)]
    Kube(#[from] KubeError),
    /// A generic probe failed.
    #[error(transparent)]
    Probe(#[from] ProbeError),
    /// Diagnostics could not be collected.
    #[error(transparent)]
    Diagnostics(#[from] DiagnosticsError),
    /// An app did not become healthy.
    #[error("app {app} failed: {message}")]
    AppFailed {
        /// The app name.
        app: AppName,
        /// A human-readable failure message.
        message: String,
    },
    /// A manifest value is invalid.
    #[error(transparent)]
    ValueError(#[from] ValueError),
    /// The suite configuration cannot satisfy a run precondition.
    #[error("{0}")]
    Config(String),
    /// A filesystem operation failed.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// An app has no rendered chart.
    #[error("app {0} has no rendered chart")]
    MissingChart(AppName),
    /// An app is missing from the manifest.
    #[error("app {0} is not declared in the manifest")]
    MissingApp(String),
    /// A namespace is missing from the manifest.
    #[error("namespace {0} is not declared in the manifest")]
    MissingNamespace(String),
    /// A project is missing from the manifest.
    #[error("project {0} is not declared in the manifest")]
    MissingProject(ProjectName),
}

impl RunError {
    fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}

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
    fs::create_dir_all(&work_dir).map_err(|source| RunError::io(&work_dir, source))?;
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
            name: cluster_name.clone(),
            kind_config,
            kubeconfig: kubeconfig.clone(),
            node_image: manifest.cluster.node_image.clone(),
            reuse: options.reuse_cluster || manifest.cluster.reuse,
            registry_enabled: manifest.registry.enabled,
            registry_host: Some(manifest.registry.host.clone()),
            mirrors: manifest.registry.mirrors.clone(),
            work_dir: work_dir.clone(),
        })
        .await?;

    info!(
        cluster = %handle.name,
        kubeconfig = %handle.kubeconfig.display(),
        "cluster is ready"
    );

    let kube = KubeClient::from_kubeconfig(&handle.kubeconfig).await?;

    if let Err(error) = install_argo_cd(runner.as_ref(), &kube, manifest, clock.as_ref()).await {
        warn!(%error, "Argo CD installation failed; keeping the cluster");
        return Err(error.into());
    }

    if let Err(error) =
        prepare_cold_start_apps(manifest, plan, &cluster, &handle, &kube, clock.as_ref()).await
    {
        warn!(%error, "cold-start preparation failed; keeping the cluster");
        return Err(error);
    }

    let render_result = render_apps(manifest, plan, &work_dir, runner.clone()).await;
    let rendered = match render_result {
        Ok(rendered) => rendered,
        Err(error) => {
            warn!(%error, "rendering failed; keeping the cluster");
            return Err(error);
        }
    };

    let charts_dir = work_dir.join("charts");
    let repository = HttpChartRepository::for_manifest(runner.clone(), manifest);
    let served = match repository.serve(charts_dir).await {
        Ok(served) => served,
        Err(error) => {
            warn!(%error, "chart repository failed; keeping the cluster");
            return Err(error.into());
        }
    };
    info!(url = %served.url, "serving the local chart repository");

    if let Err(error) = apply_namespaces_and_projects(manifest, plan, &kube, &served.url).await {
        served.shutdown();
        warn!(%error, "applying Argo CD namespaces and projects failed; keeping the cluster");
        return Err(error);
    }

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
        let chart = PublishedChart::new(
            served.url.clone(),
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
        if let Err(error) = apply_application(&kube, &resource, ApplyOptions::default()).await {
            served.shutdown();
            warn!(cluster = %handle.name, kubeconfig = %handle.kubeconfig.display(), %error, "applying the Application failed; keeping the cluster");
            return Err(error.into());
        }
        let timeout = app
            .timeout_seconds
            .map_or_else(|| manifest.render.timeout.get(), Duration::from_secs);
        let span = task_span(
            "wait application",
            &format!("{}/{}", options.run_id, app.name),
            Some(app.name.as_str()),
            "app.wait",
        );
        let started = Instant::now();
        let wait = wait_for_application(
            &kube,
            manifest.argocd.namespace.as_str(),
            app,
            &rendered.chart_version.to_string(),
            timeout,
            options.fast_fail,
            clock.as_ref(),
        )
        .instrument(span.clone())
        .await;
        let wait = match wait {
            Ok(()) => {
                // A dependency's CRDs may become Established just after its
                // Application reports Healthy. Wait before applying a dependent
                // that may need those CRDs.
                wait_for_cluster_crds(&kube, clock.as_ref()).await
            }
            Err(message) => Err(message),
        };

        if let Err(message) = wait {
            record_task_error(&span, ErrorType::Argocd);
            let diagnostics = collect_diagnostics(
                &kube,
                manifest,
                plan,
                &options.run_id,
                &results,
                app,
                &message,
            )
            .await;
            served.shutdown();
            warn!(
                cluster = %handle.name,
                kubeconfig = %handle.kubeconfig.display(),
                diagnostics = ?diagnostics,
                "app failed; keeping the cluster for inspection"
            );
            return Err(RunError::AppFailed {
                app: app.name.clone(),
                message,
            });
        }
        record_task_result(&span, RunResult::Success);

        let probe_span = task_span(
            "run probe",
            &format!("{}/{}", options.run_id, app.name),
            Some(app.name.as_str()),
            "app.probe",
        );
        let probe = wait_for_probe(&kube, app, clock.as_ref())
            .instrument(probe_span.clone())
            .await;
        let probe = match probe {
            Ok(probe) => probe,
            Err(message) => {
                record_task_error(&probe_span, ErrorType::Probe);
                let diagnostics = collect_diagnostics(
                    &kube,
                    manifest,
                    plan,
                    &options.run_id,
                    &results,
                    app,
                    &message,
                )
                .await;
                served.shutdown();
                warn!(
                    cluster = %handle.name,
                    kubeconfig = %handle.kubeconfig.display(),
                    diagnostics = ?diagnostics,
                    "probe failed; keeping the cluster for inspection"
                );
                return Err(RunError::AppFailed {
                    app: app.name.clone(),
                    message,
                });
            }
        };
        record_task_result(&probe_span, RunResult::Success);

        results.push(AppRunResult {
            app: app.name.clone(),
            result: RunResult::Success,
            duration: started.elapsed(),
            probe: Some(probe),
        });
    }

    served.shutdown();
    cluster.cleanup(&handle, options.keep_cluster).await?;

    Ok(RunReport {
        cluster: handle.name,
        apps: results,
        kept_cluster: options.keep_cluster || !handle.created,
        diagnostics: None,
    })
}

async fn render_apps(
    manifest: &Manifest,
    plan: &Plan,
    work_dir: &std::path::Path,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_error_keeps_app_name() {
        let error = RunError::AppFailed {
            app: AppName::new("demo").unwrap(),
            message: "boom".to_owned(),
        };
        assert!(error.to_string().contains("demo"));
    }
}
