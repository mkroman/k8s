//! Resource and request descriptors for the Kubernetes API boundary.

use std::time::Duration;

use kube::api::{ApiResource, PropagationPolicy};
use kube::core::GroupVersionKind;

/// A concrete Kubernetes API resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResourceType {
    /// The API group. The core group is the empty string.
    pub group: &'static str,
    /// The API version.
    pub version: &'static str,
    /// The kind, in `PascalCase`.
    pub kind: &'static str,
    /// The plural resource name.
    pub plural: &'static str,
    /// Whether the resource is namespaced.
    pub namespaced: bool,
}

impl ResourceType {
    /// Returns the `apiVersion` string.
    #[must_use]
    pub fn api_version(self) -> String {
        if self.group.is_empty() {
            self.version.to_owned()
        } else {
            format!("{}/{}", self.group, self.version)
        }
    }

    /// Returns the kube API resource descriptor.
    #[must_use]
    pub fn api_resource(self) -> ApiResource {
        let gvk = GroupVersionKind::gvk(self.group, self.version, self.kind);
        ApiResource::from_gvk_with_plural(&gvk, self.plural)
    }
}

/// A reference to a single Kubernetes object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceKey {
    /// The resource type.
    pub resource: ResourceType,
    /// The namespace, or `None` for a cluster-scoped resource.
    pub namespace: Option<String>,
    /// The object name.
    pub name: String,
}

impl ResourceKey {
    /// Creates a namespaced object reference.
    #[must_use]
    pub fn namespaced(
        resource: ResourceType,
        namespace: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            resource,
            namespace: Some(namespace.into()),
            name: name.into(),
        }
    }

    /// Creates a cluster-scoped object reference.
    #[must_use]
    pub fn cluster(resource: ResourceType, name: impl Into<String>) -> Self {
        Self {
            resource,
            namespace: None,
            name: name.into(),
        }
    }
}

/// Options for a server-side apply.
#[derive(Clone, Debug)]
pub struct ApplyOptions {
    /// The field manager.
    pub field_manager: String,
    /// Validate fields strictly.
    pub strict: bool,
    /// Perform a dry run only.
    pub dry_run: bool,
    /// Force ownership conflicts.
    pub force: bool,
}

impl Default for ApplyOptions {
    fn default() -> Self {
        Self {
            field_manager: "astrarium".to_owned(),
            strict: true,
            dry_run: false,
            force: true,
        }
    }
}

impl ApplyOptions {
    /// Returns dry-run options for a validation pass.
    #[must_use]
    pub fn dry_run() -> Self {
        Self {
            dry_run: true,
            ..Self::default()
        }
    }
}

/// Options for deleting an object.
#[derive(Clone, Debug, Default)]
pub struct DeleteOptions {
    /// The garbage-collection policy.
    pub propagation: Option<PropagationPolicy>,
    /// The grace period in seconds.
    pub grace_period: Option<u32>,
}

/// A request for the last lines of a pod container's logs.
#[derive(Clone, Debug)]
pub struct LogRequest {
    /// The pod namespace.
    pub namespace: String,
    /// The pod name.
    pub pod: String,
    /// The container, or `None` for the default container.
    pub container: Option<String>,
    /// Read the previous container instance's logs.
    pub previous: bool,
    /// The maximum number of lines.
    pub tail_lines: u32,
}

/// The default maximum time to wait for a command and its output streams.
pub const DEFAULT_EXEC_TIMEOUT: Duration = Duration::from_secs(30);

/// A command to execute in a running container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecRequest {
    /// The pod namespace.
    pub namespace: String,
    /// The pod name.
    pub pod: String,
    /// The container, or `None` for the pod's default container.
    pub container: Option<String>,
    /// The command and its arguments.
    pub command: Vec<String>,
    /// The maximum time to wait for the command to finish.
    pub timeout: Duration,
}

/// The captured result of a container command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecOutput {
    /// Standard output.
    pub stdout: String,
    /// Standard error.
    pub stderr: String,
    /// Whether the command exited successfully.
    pub success: bool,
}

/// A Kubernetes object identified by API version and kind.
///
/// Manifest probes declare objects this way, so the client can resolve the
/// plural resource name through API discovery instead of guessing it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectReference {
    /// The object's `apiVersion`.
    pub api_version: String,
    /// The object's `kind`.
    pub kind: String,
    /// The namespace, or `None` for a cluster-scoped object.
    pub namespace: Option<String>,
    /// The object name.
    pub name: String,
}

impl ObjectReference {
    /// Creates a reference to a namespaced object.
    #[must_use]
    pub fn namespaced(
        api_version: impl Into<String>,
        kind: impl Into<String>,
        namespace: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            api_version: api_version.into(),
            kind: kind.into(),
            namespace: Some(namespace.into()),
            name: name.into(),
        }
    }

    /// Creates a reference to a cluster-scoped object.
    #[must_use]
    pub fn cluster(
        api_version: impl Into<String>,
        kind: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            api_version: api_version.into(),
            kind: kind.into(),
            namespace: None,
            name: name.into(),
        }
    }
}

/// A request to the Kubernetes API service proxy.
///
/// The proxy reaches a Service through the API server, which is how Astrarium
/// queries Prometheus without a port-forward or an extra CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyRequest {
    /// The namespace of the Service.
    pub namespace: String,
    /// The Service name.
    pub service: String,
    /// The Service port number.
    pub port: u16,
    /// The path below `/proxy`, for example `/api/v1/targets?state=active`.
    pub path: String,
}

impl ProxyRequest {
    /// Creates a proxy request. A missing leading `/` is added to `path`.
    #[must_use]
    pub fn new(
        namespace: impl Into<String>,
        service: impl Into<String>,
        port: u16,
        path: impl Into<String>,
    ) -> Self {
        let path = path.into();
        let path = if path.starts_with('/') {
            path
        } else {
            format!("/{path}")
        };
        Self {
            namespace: namespace.into(),
            service: service.into(),
            port,
            path,
        }
    }
}
