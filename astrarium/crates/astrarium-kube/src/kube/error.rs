//! Errors from the Kubernetes API boundary.

use thiserror::Error;

/// An error from the Kubernetes API boundary.
#[derive(Debug, Error)]
pub enum KubeError {
    /// The client could not be constructed.
    #[error("failed to construct Kubernetes client: {source}")]
    Client {
        /// The underlying kube error.
        #[source]
        source: kube::Error,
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
        source: kube::Error,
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
        source: Box<kube::Error>,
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
        source: Box<kube::Error>,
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
    pub(super) fn api(kind: &'static str, name: impl Into<String>, source: kube::Error) -> Self {
        Self::Api {
            kind,
            name: name.into(),
            source,
        }
    }

    pub(super) fn api_object(
        api_version: impl Into<String>,
        kind: impl Into<String>,
        name: impl Into<String>,
        source: kube::Error,
    ) -> Self {
        Self::ApiObject {
            api_version: api_version.into(),
            kind: kind.into(),
            name: name.into(),
            source: Box::new(source),
        }
    }

    pub(super) fn request(message: impl Into<String>) -> Self {
        Self::Request {
            message: message.into(),
        }
    }

    pub(super) fn exec(pod: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Exec {
            pod: pod.into(),
            message: message.into(),
        }
    }
}

pub(super) fn is_not_found(error: &kube::Error) -> bool {
    matches!(error, kube::Error::Api(response) if response.code == 404)
}
