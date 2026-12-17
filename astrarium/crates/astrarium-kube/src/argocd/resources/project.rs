//! Argo CD `AppProject` wire types.

use kube::CustomResource;
use serde::{Deserialize, Serialize};

use super::application::ApplicationDestination;

/// An Argo CD `AppProject`.
#[derive(CustomResource, Clone, Debug, Default, Deserialize, Serialize)]
#[kube(
    group = "argoproj.io",
    version = "v1alpha1",
    kind = "AppProject",
    plural = "appprojects",
    namespaced,
    schema = "disabled"
)]
#[serde(rename_all = "camelCase")]
pub struct AppProjectSpec {
    /// A human-readable description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Allowed source repositories.
    #[serde(default)]
    pub source_repos: Vec<String>,
    /// Allowed destinations.
    #[serde(default)]
    pub destinations: Vec<ApplicationDestination>,
    /// Allowed cluster-scoped resources. An empty list denies every
    /// cluster-scoped kind.
    #[serde(default)]
    pub cluster_resource_whitelist: Vec<ResourceKind>,
    /// Denied cluster-scoped resources.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cluster_resource_blacklist: Vec<ResourceKind>,
    /// Allowed namespaced resources. `Some(vec![])` is an explicit empty
    /// allow-list and must serialize as `[]`; `None` leaves Argo CD's default
    /// in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace_resource_whitelist: Option<Vec<ResourceKind>>,
    /// Denied namespaced resources. `Some(vec![])` is explicit and serializes
    /// as `[]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace_resource_blacklist: Option<Vec<ResourceKind>>,
}

/// A Kubernetes group/kind pair in an `AppProject` policy.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceKind {
    /// The API group, or the empty string for the core group.
    #[serde(default)]
    pub group: String,
    /// The kind.
    pub kind: String,
}
