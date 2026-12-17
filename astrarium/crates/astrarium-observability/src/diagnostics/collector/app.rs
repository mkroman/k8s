//! The diagnostics collector and its per-app collection.
//!
//! Collection is best effort: every Kubernetes API call degrades to empty
//! diagnostics with a warning instead of failing the run.

use std::fmt;

use jiff::Timestamp;
use tracing::warn;

use astrarium_kube::argocd::ApplicationStatus;
use astrarium_kube::kube::{APPLICATION, KubeApi, ResourceKey};
use astrarium_suite::AppName;
use astrarium_toolchain::redact;

use super::argocd;
use super::parse;
use super::pods;
use crate::diagnostics::report::{
    AppDiagnostics, AppRequest, DiagnosticsReport, DiagnosticsRequest, ResourceDiagnostic,
};

/// The Argo CD status fields extracted for one app's diagnostics.
///
/// Free-form messages are redacted; status, revision and phase values are
/// reported verbatim.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ApplicationSummary {
    /// The health status.
    pub(super) health: Option<String>,
    /// The redacted health message.
    pub(super) health_message: Option<String>,
    /// The sync status.
    pub(super) sync: Option<String>,
    /// The last synced revision.
    pub(super) revision: Option<String>,
    /// The last operation phase.
    pub(super) operation: Option<String>,
    /// The redacted last operation message.
    pub(super) operation_message: Option<String>,
}

impl ApplicationSummary {
    /// Extracts the summary from an Argo CD Application status.
    #[must_use]
    pub(super) fn from_status(status: Option<&ApplicationStatus>) -> Self {
        let Some(status) = status else {
            return Self::default();
        };
        let health = status.health.as_ref();
        let sync = status.sync.as_ref();
        let operation = status.operation_state.as_ref();
        Self {
            health: health.and_then(|health| health.status.clone()),
            health_message: health
                .and_then(|health| health.message.as_deref())
                .map(redact::text),
            sync: sync.and_then(|sync| sync.status.clone()),
            revision: sync.and_then(|sync| sync.revision.clone()),
            operation: operation.map(|operation| operation.phase.clone()),
            operation_message: operation
                .and_then(|operation| operation.message.as_deref())
                .map(redact::text),
        }
    }
}

impl From<Option<&ApplicationStatus>> for ApplicationSummary {
    fn from(status: Option<&ApplicationStatus>) -> Self {
        Self::from_status(status)
    }
}

/// How many apps are collected at once.
const APP_COLLECTION_CONCURRENCY: usize = 4;

/// Collects best-effort failure diagnostics through [`KubeApi`].
///
/// A Kubernetes API failure never fails collection: diagnostics exist to
/// explain failures, so a missing object or an unreachable log endpoint is
/// logged and skipped.
pub struct DiagnosticsCollector<'kube> {
    kube: &'kube dyn KubeApi,
    argocd_namespace: String,
    log_tail_lines: u32,
    argo_log_tail_lines: u32,
    argo_error_limit: usize,
}

impl fmt::Debug for DiagnosticsCollector<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DiagnosticsCollector")
            .field("argocd_namespace", &self.argocd_namespace)
            .field("log_tail_lines", &self.log_tail_lines)
            .field("argo_log_tail_lines", &self.argo_log_tail_lines)
            .field("argo_error_limit", &self.argo_error_limit)
            .finish_non_exhaustive()
    }
}

impl<'kube> DiagnosticsCollector<'kube> {
    /// Creates a collector for an Argo CD namespace.
    #[must_use]
    pub fn new(kube: &'kube dyn KubeApi, argocd_namespace: impl Into<String>) -> Self {
        let argocd_namespace: String = argocd_namespace.into();
        Self {
            kube,
            argocd_namespace,
            log_tail_lines: 100,
            argo_log_tail_lines: 500,
            argo_error_limit: 30,
        }
    }

    /// Collects a report.
    ///
    /// Apps are processed concurrently with bounded parallelism and reported
    /// in name order. Pods, containers and events are sorted so repeated runs
    /// produce stable reports.
    pub async fn collect(&self, request: DiagnosticsRequest) -> DiagnosticsReport {
        use futures::StreamExt as _;

        let mut requests = request.apps;
        requests.sort_by(|left, right| left.app.as_str().cmp(right.app.as_str()));

        let mut collected: Vec<(usize, AppDiagnostics)> =
            futures::stream::iter(requests.iter().enumerate())
                .map(|(index, app)| async move { (index, self.collect_app(app).await) })
                .buffer_unordered(APP_COLLECTION_CONCURRENCY)
                .collect()
                .await;
        collected.sort_by_key(|(index, _)| *index);
        let apps = collected
            .into_iter()
            .map(|(_, app)| app)
            .collect::<Vec<_>>();
        let argocd = argocd::collect(
            self.kube,
            &self.argocd_namespace,
            self.argo_log_tail_lines,
            self.argo_error_limit,
        )
        .await;

        DiagnosticsReport {
            generated_at: Timestamp::now(),
            run_id: request.run_id,
            summary: redact::text(&request.summary),
            apps,
            argocd,
        }
    }

    async fn collect_app(&self, request: &AppRequest) -> AppDiagnostics {
        let status = self.application_status(&request.app).await;
        let summary = ApplicationSummary::from(status.as_ref());
        let pods = pods::collect_pods(self.kube, &request.app, &request.namespace).await;
        let (logs, previous_logs) =
            pods::collect_pod_logs(self.kube, &request.namespace, &pods, self.log_tail_lines).await;
        let events = pods::collect_events(self.kube, &request.app, &request.namespace).await;
        let resources = redact_resources(&request.resources);

        AppDiagnostics {
            app: Some(request.app.clone()),
            namespace: Some(request.namespace.to_string()),
            phase: request.phase.clone(),
            result: request.result,
            message: request.message.as_deref().map(redact::text),
            health: summary.health,
            health_message: summary.health_message,
            sync: summary.sync,
            revision: summary.revision,
            operation: summary.operation,
            operation_message: summary.operation_message,
            resources,
            pods,
            events,
            logs,
            previous_logs,
        }
    }

    async fn application_status(&self, app: &AppName) -> Option<ApplicationStatus> {
        let key = ResourceKey::namespaced(APPLICATION, self.argocd_namespace.clone(), app.as_str());
        match self.kube.get(key).await {
            Ok(Some(object)) => parse::parse_application_status(&object),
            Ok(None) => None,
            Err(error) => {
                warn!(%app, %error, "failed to read the Application for diagnostics");
                None
            }
        }
    }
}

fn redact_resources(resources: &[ResourceDiagnostic]) -> Vec<ResourceDiagnostic> {
    resources
        .iter()
        .map(|resource| ResourceDiagnostic {
            message: redact::text(&resource.message),
            ..resource.clone()
        })
        .collect()
}
