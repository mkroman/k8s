//! The object-safe Kubernetes API boundary.

use async_trait::async_trait;
use kube::core::DynamicObject;

use super::error::KubeError;
use super::spec::{
    ApplyOptions, DeleteOptions, ExecOutput, ExecRequest, LogRequest, ObjectReference,
    ProxyRequest, ResourceKey, ResourceType,
};

/// Kubernetes operations used by Astrarium.
#[async_trait]
pub trait KubeApi: Send + Sync {
    /// Applies an object with server-side apply.
    async fn apply(
        &self,
        key: ResourceKey,
        object: DynamicObject,
        options: ApplyOptions,
    ) -> Result<DynamicObject, KubeError>;

    /// Applies an object whose API resource must be discovered from its
    /// `apiVersion` and `kind`.
    ///
    /// This is used for the Argo CD installation manifests, which contain many
    /// kinds that are not part of the typed resource catalogue. The default
    /// implementation reports that dynamic apply is unsupported so existing
    /// test fakes do not need to implement it.
    async fn apply_dynamic(
        &self,
        _object: DynamicObject,
        _options: ApplyOptions,
    ) -> Result<DynamicObject, KubeError> {
        Err(KubeError::request(
            "dynamic apply is not implemented by this KubeApi",
        ))
    }

    /// Fetches an object, returning `None` for HTTP 404.
    async fn get(&self, key: ResourceKey) -> Result<Option<DynamicObject>, KubeError>;

    /// Fetches an object by `apiVersion` and `kind`.
    ///
    /// The plural resource name is resolved with Kubernetes API discovery.
    /// Returns `None` for HTTP 404.
    async fn get_object(
        &self,
        reference: ObjectReference,
    ) -> Result<Option<DynamicObject>, KubeError>;

    /// Performs a GET through the Kubernetes API service proxy.
    async fn service_proxy(&self, request: ProxyRequest) -> Result<String, KubeError>;

    /// Lists objects.
    async fn list(
        &self,
        resource: ResourceType,
        namespace: Option<String>,
        label_selector: Option<String>,
    ) -> Result<Vec<DynamicObject>, KubeError>;

    /// Deletes an object, treating HTTP 404 as success.
    async fn delete(&self, key: ResourceKey, options: DeleteOptions) -> Result<(), KubeError>;

    /// Fetches pod container logs.
    async fn logs(&self, request: LogRequest) -> Result<String, KubeError>;

    /// Executes a command in a running container.
    ///
    /// The default implementation reports that exec is unsupported so test
    /// fakes that do not exercise it need no extra code.
    async fn exec(&self, _request: ExecRequest) -> Result<ExecOutput, KubeError> {
        Err(KubeError::request(
            "exec is not implemented by this KubeApi",
        ))
    }
}
