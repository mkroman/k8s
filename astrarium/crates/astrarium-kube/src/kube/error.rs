//! Errors from the Kubernetes API boundary.

use kube::Error as KubeClientError;
use thiserror::Error;

/// An error from the Kubernetes API boundary.
#[derive(Debug, Error)]
#[must_use]
pub enum KubeError {
    /// The client could not be constructed.
    #[error("failed to construct Kubernetes client: {source}")]
    Client {
        /// The underlying kube error.
        #[source]
        source: KubeClientError,
    },
    /// A Kubernetes API request failed.
    #[error("Kubernetes API request failed for {kind} {name}: {source}")]
    Api {
        /// The resource kind.
        kind: &'static str,
        /// The object name, or a list description.
        name: String,
        /// The underlying kube error.
        #[source]
        source: KubeClientError,
    },
    /// A namespaced resource was requested without a namespace.
    #[error("{kind} is namespaced; a namespace is required")]
    MissingNamespace {
        /// The resource kind.
        kind: &'static str,
    },
    /// A dynamically discovered resource could not be resolved.
    #[error("failed to discover {api_version} {kind}: {source}")]
    Discovery {
        /// The requested API version.
        api_version: String,
        /// The requested kind.
        kind: String,
        /// The underlying kube error.
        #[source]
        source: Box<KubeClientError>,
    },
    /// A request for an object identified by API version and kind failed.
    #[error("Kubernetes API request failed for {api_version} {kind} {name}: {source}")]
    ApiObject {
        /// The requested API version.
        api_version: String,
        /// The requested kind.
        kind: String,
        /// The object name.
        name: String,
        /// The underlying kube error.
        #[source]
        source: Box<KubeClientError>,
    },
    /// A namespaced object reference has no namespace.
    #[error("{api_version} {kind} is namespaced; a namespace is required")]
    MissingObjectNamespace {
        /// The requested API version.
        api_version: String,
        /// The requested kind.
        kind: String,
    },
    /// A request could not be built.
    #[error("invalid Kubernetes API request: {message}")]
    Request {
        /// A description of the problem.
        message: String,
    },
    /// Reading from an exec stream failed.
    #[error("failed to read exec output for pod {pod}: {message}")]
    Exec {
        /// The pod name.
        pod: String,
        /// A description of the failure.
        message: String,
    },
}

impl KubeError {
    pub(super) fn api(
        kind: &'static str,
        name: impl Into<String>,
        source: KubeClientError,
    ) -> Self {
        let name: String = name.into();
        Self::Api { kind, name, source }
    }

    pub(super) fn api_object(
        api_version: impl Into<String>,
        kind: impl Into<String>,
        name: impl Into<String>,
        source: KubeClientError,
    ) -> Self {
        let api_version: String = api_version.into();
        let kind: String = kind.into();
        let name: String = name.into();
        Self::ApiObject {
            api_version,
            kind,
            name,
            source: Box::new(source),
        }
    }

    pub(super) fn request(message: impl Into<String>) -> Self {
        let message: String = message.into();
        Self::Request { message }
    }

    pub(super) fn exec(pod: impl Into<String>, message: impl Into<String>) -> Self {
        let pod: String = pod.into();
        let message: String = message.into();
        Self::Exec { pod, message }
    }
}

#[must_use]
pub(super) fn is_not_found(error: &KubeClientError) -> bool {
    matches!(error, KubeClientError::Api(response) if response.code == 404)
}
