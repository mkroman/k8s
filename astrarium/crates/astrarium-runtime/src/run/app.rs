//! Per-app Application application, wait and probe execution.

use std::time::{Duration, Instant};

use tracing::{Instrument as _, warn};

use astrarium_kube::argocd::{PublishedChart, application_for_manifest, apply_application};
use astrarium_kube::kube::ApplyOptions;
use astrarium_render::RenderedApp;
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::AppSpec;

use astrarium_observability::telemetry::{RunResult, record_task_result, task_span};

use super::error::RunError;
use super::failure::{AppFailureKind, FailureContext};
use super::report::AppRunResult;
use super::wait::{wait_for_application, wait_for_cluster_crds, wait_for_probe};

/// Applies one app and waits for its Application and post-sync checks.
pub(super) async fn run_app(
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
