//! Post-sync and cold-image probe expectations.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::NamespaceName;

/// Resources that must be removed before a cold-image probe can run.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StaleProbeResources {
    /// The namespace that contains the resources.
    pub namespace: NamespaceName,
    /// Resources such as `daemonset/spegel-cleanup`.
    #[serde(default)]
    pub resource_names: Vec<String>,
    /// Pod label selectors to delete.
    #[serde(default)]
    pub pod_label_selectors: Vec<String>,
}

/// A concrete Kubernetes object that must exist after an app is healthy.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceRef {
    /// The API version, for example `apps/v1` or `v1`.
    pub api_version: String,
    /// The kind.
    pub kind: String,
    /// The namespace, or `None` for cluster-scoped objects.
    pub namespace: Option<NamespaceName>,
    /// The object name.
    pub name: String,
}

/// Prometheus targets that must be up after an app is healthy.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrometheusTargets {
    /// The namespace of the Prometheus service.
    pub namespace: NamespaceName,
    /// The Prometheus service name.
    pub service: String,
    /// The Prometheus HTTP port.
    pub port: u16,
    /// The `job` label values that must all have an `up` target.
    pub jobs: Vec<String>,
}
