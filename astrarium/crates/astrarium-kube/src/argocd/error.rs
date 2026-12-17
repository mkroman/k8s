//! Errors while building or applying Argo CD resources.

use serde_json::Error as JsonError;
use thiserror::Error;

use astrarium_suite::manifest::ManifestError;

use crate::kube::KubeError;

/// An error while building or applying an Argo CD resource.
#[derive(Debug, Error)]
#[must_use]
pub enum ArgoError {
    /// A Kubernetes API request failed.
    #[error(transparent)]
    Kube(#[from] KubeError),
    /// The dependency graph could not be resolved.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// A typed resource could not be encoded as a dynamic object.
    #[error("failed to encode {kind}: {source}")]
    Encode {
        /// The resource kind.
        kind: &'static str,
        /// The JSON error.
        #[source]
        source: JsonError,
    },
    /// A resource has no name.
    #[error("{kind} has no metadata.name")]
    MissingName {
        /// The resource kind.
        kind: &'static str,
    },
    /// A namespaced resource has no namespace.
    #[error("{kind} is namespaced but metadata.namespace is empty")]
    MissingNamespace {
        /// The resource kind.
        kind: &'static str,
    },
}
