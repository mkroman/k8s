//! Failure diagnostics for a suite run.

use std::collections::HashSet;
use std::path::PathBuf;

use tracing::{Span, warn};

use astrarium_kube::cluster::ClusterHandle;
use astrarium_kube::kube::KubeApi;
use astrarium_observability::diagnostics::{AppRequest, DiagnosticsCollector, DiagnosticsRequest};
use astrarium_observability::telemetry;
use astrarium_observability::telemetry::{ErrorType, RunResult};
use astrarium_render::ServedChartRepository;
use astrarium_suite::manifest::{AppSpec, Manifest};
use astrarium_suite::plan::Plan;

use super::error::RunError;
use super::report::AppRunResult;

/// Collects and writes diagnostics for a failed app, returning the report path.
pub(super) async fn collect_diagnostics(
    kube: &dyn KubeApi,
    manifest: &Manifest,
    plan: &Plan,
    run_id: &str,
    results: &[AppRunResult],
    failed: &AppSpec,
    message: &str,
) -> Option<PathBuf> {
    let mut request = DiagnosticsRequest::new(run_id, format!("app {} failed", failed.name));
    let completed: HashSet<&str> = results.iter().map(|result| result.app.as_str()).collect();
    for planned in &plan.apps {
        let app = manifest.app(planned.name.as_str())?;
        let result = if app.name == failed.name {
            RunResult::Failure
        } else if completed.contains(app.name.as_str()) {
            RunResult::Success
        } else {
            RunResult::Skip
        };
        let mut app_request = AppRequest::new(
            app.name.clone(),
            app.namespace.clone(),
            format!("app.{}", result.as_str()),
            result,
        );
        if app.name == failed.name {
            app_request = app_request.with_message(message.to_owned());
        }
        request = request.with_app(app_request);
    }

    let directory = manifest.project.root.join("diagnostics").join(run_id);
    let collector = DiagnosticsCollector::new(kube, manifest.argocd.namespace.as_str());
    let report = collector.collect(request).await;
    match report.write(&directory) {
        Ok(path) => {
            if let Err(error) = report.emit_ci() {
                warn!(%error, "failed to publish diagnostics to the CI summary");
            }
            Some(path)
        }
        Err(error) => {
            warn!(%error, "failed to write diagnostics");
            None
        }
    }
}

/// The phase in which an app failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AppFailureKind {
    /// The Application did not become Synced and Healthy.
    Wait,
    /// The generic post-sync checks did not pass.
    Probe,
}

impl AppFailureKind {
    /// Returns the `error.type` recorded on the failed task span.
    const fn error_type(self) -> ErrorType {
        match self {
            Self::Wait => ErrorType::Argocd,
            Self::Probe => ErrorType::Probe,
        }
    }

    /// Returns the warning logged after diagnostics are written.
    const fn warning(self) -> &'static str {
        match self {
            Self::Wait => "app failed; keeping the cluster for inspection",
            Self::Probe => "probe failed; keeping the cluster for inspection",
        }
    }
}

/// The run-scoped handles needed to report an app failure.
///
/// Per-app state, such as the completed results and the failed app, is passed
/// to [`FailureContext::report`] instead of being stored here.
pub(super) struct FailureContext<'run> {
    /// The Kubernetes client.
    pub(super) kube: &'run dyn KubeApi,
    /// The suite manifest.
    pub(super) manifest: &'run Manifest,
    /// The selected plan.
    pub(super) plan: &'run Plan,
    /// The run identifier used for diagnostics.
    pub(super) run_id: &'run str,
    /// The cluster kept for inspection.
    pub(super) cluster: &'run ClusterHandle,
    /// The chart repository served to Argo CD.
    pub(super) repository: &'run ServedChartRepository,
}

impl FailureContext<'_> {
    /// Records the failure, collects diagnostics, stops the chart repository
    /// and returns the app error.
    ///
    /// The span records the error before diagnostics are collected, and the
    /// repository stops before the error is returned, matching both failure
    /// branches of the suite run.
    pub(super) async fn report(
        &self,
        kind: AppFailureKind,
        span: &Span,
        results: &[AppRunResult],
        app: &AppSpec,
        message: String,
    ) -> RunError {
        telemetry::record_task_error(span, kind.error_type());
        let diagnostics = collect_diagnostics(
            self.kube,
            self.manifest,
            self.plan,
            self.run_id,
            results,
            app,
            &message,
        )
        .await;
        self.repository.shutdown();
        warn!(
            target: "astrarium_runtime::run",
            cluster = %self.cluster.name,
            kubeconfig = %self.cluster.kubeconfig.display(),
            diagnostics = ?diagnostics,
            "{}",
            kind.warning()
        );
        RunError::AppFailed {
            app: app.name.clone(),
            message,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_kinds_keep_their_message_and_error_mapping() {
        assert_eq!(AppFailureKind::Wait.error_type(), ErrorType::Argocd);
        assert_eq!(AppFailureKind::Probe.error_type(), ErrorType::Probe);
        assert_eq!(
            AppFailureKind::Wait.warning(),
            "app failed; keeping the cluster for inspection"
        );
        assert_eq!(
            AppFailureKind::Probe.warning(),
            "probe failed; keeping the cluster for inspection"
        );
    }
}
