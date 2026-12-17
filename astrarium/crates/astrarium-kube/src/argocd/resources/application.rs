//! Argo CD `Application` wire types.

use kube::CustomResource;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// An Argo CD Application.
#[derive(CustomResource, Clone, Debug, Deserialize, Serialize)]
#[kube(
    group = "argoproj.io",
    version = "v1alpha1",
    kind = "Application",
    plural = "applications",
    namespaced,
    status = "ApplicationStatus",
    schema = "disabled"
)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationSpec {
    /// The `AppProject` that owns this application.
    pub project: String,
    /// The chart source.
    pub source: ApplicationSource,
    /// The destination cluster and namespace.
    pub destination: ApplicationDestination,
    /// The sync policy, or `None` for manual sync.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_policy: Option<ApplicationSyncPolicy>,
}

/// An Argo CD Application source.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationSource {
    /// The repository URL.
    #[serde(rename = "repoURL")]
    pub repo_url: String,
    /// The chart name for a Helm repository source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chart: Option<String>,
    /// The exact chart version or Git revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_revision: Option<String>,
    /// Helm-specific source settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub helm: Option<ApplicationSourceHelm>,
}

/// Helm-specific Application source settings.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationSourceHelm {
    /// The release name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_name: Option<String>,
    /// Inline values, passed as `valuesObject` to preserve JSON types.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values_object: Option<Value>,
}

/// An Argo CD Application destination.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationDestination {
    /// The API server URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The cluster name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The destination namespace.
    pub namespace: String,
}

/// An Argo CD sync policy.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationSyncPolicy {
    /// Automated sync settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automated: Option<AutomatedSync>,
    /// Argo CD sync options.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sync_options: Vec<String>,
    /// Retry settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<SyncRetry>,
}

/// Automated sync settings.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomatedSync {
    /// Prune resources removed from the source.
    pub prune: bool,
    /// Self-heal drift.
    pub self_heal: bool,
    /// Allow an empty application to be synced.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_empty: bool,
}

/// Retry settings for a sync policy.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncRetry {
    /// The number of retries.
    pub limit: u32,
    /// The backoff configuration.
    pub backoff: SyncRetryBackoff,
}

/// Exponential retry backoff.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncRetryBackoff {
    /// The initial duration, for example `5s`.
    pub duration: String,
    /// The multiplier.
    pub factor: u32,
    /// The maximum duration, for example `5m`.
    pub max_duration: String,
}

/// The Argo CD Application status fields Astrarium reads.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApplicationStatus {
    /// Health status.
    pub health: Option<HealthStatus>,
    /// Sync status.
    pub sync: Option<SyncStatus>,
    /// The last operation.
    pub operation_state: Option<OperationState>,
}

/// Argo CD health status.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HealthStatus {
    /// `Healthy`, `Progressing`, `Degraded`, `Suspended`, `Missing` or
    /// `Unknown`.
    pub status: Option<String>,
    /// A human-readable message.
    pub message: Option<String>,
}

/// Argo CD sync status.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SyncStatus {
    /// `Synced`, `OutOfSync` or `Unknown`.
    pub status: Option<String>,
    /// The revision Argo CD last synced.
    pub revision: Option<String>,
}

/// Argo CD operation state.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OperationState {
    /// `Running`, `Succeeded`, `Failed` or `Error`.
    pub phase: String,
    /// A human-readable message.
    pub message: Option<String>,
    /// The start time as an RFC 3339 string.
    pub started_at: Option<String>,
    /// The finish time as an RFC 3339 string.
    pub finished_at: Option<String>,
    /// The number of retries already attempted.
    pub retry_count: i64,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Application, ApplicationStatus};

    #[test]
    fn legacy_status_summary_is_ignored() {
        let status: ApplicationStatus = serde_json::from_value(json!({
            "health": {"status": "Healthy"},
            "sync": {"status": "Synced", "revision": "0.1.0"},
            "summary": {"images": ["demo:v1.2.3"], "externalURLs": []},
        }))
        .expect("legacy status");

        assert_eq!(
            status.health.and_then(|health| health.status).as_deref(),
            Some("Healthy")
        );
        assert_eq!(
            status.sync.and_then(|sync| sync.status).as_deref(),
            Some("Synced")
        );
    }

    #[test]
    fn legacy_spec_source_fields_are_ignored() {
        let application: Application = serde_json::from_value(json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "Application",
            "metadata": {"name": "demo", "namespace": "argocd"},
            "spec": {
                "project": "demo",
                "revisionHistoryLimit": 3,
                "ignoreDifferences": [{"group": "apps", "kind": "Deployment"}],
                "source": {
                    "repoURL": "http://127.0.0.1:1234",
                    "chart": "demo",
                    "targetRevision": "0.1.0",
                    "path": "charts/demo",
                    "helm": {
                        "releaseName": "demo",
                        "valueFiles": ["values-prod.yaml"],
                        "parameters": [{"name": "image.tag", "value": "v1.2.3"}],
                        "valuesObject": {"replicaCount": 1}
                    }
                },
                "destination": {
                    "server": "https://kubernetes.default.svc",
                    "namespace": "demo"
                }
            }
        }))
        .expect("legacy application");

        let source = &application.spec.source;
        assert_eq!(application.spec.project, "demo");
        assert_eq!(source.chart.as_deref(), Some("demo"));
        assert_eq!(source.target_revision.as_deref(), Some("0.1.0"));
        let helm = source.helm.as_ref().expect("helm");
        assert_eq!(helm.release_name.as_deref(), Some("demo"));
        assert_eq!(helm.values_object, Some(json!({"replicaCount": 1})));
    }
}
