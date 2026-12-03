//! The object-safe Kubernetes API boundary.

use kube::core::DynamicObject;

use astrarium_suite::BoxFuture;

use super::error::KubeError;
use super::spec::{
    ApplyOptions, DeleteOptions, ExecOutput, ExecRequest, LogRequest, ObjectReference,
    ProxyRequest, ResourceKey, ResourceType,
};

/// Kubernetes operations used by Astrarium.
pub trait KubeApi: Send + Sync {
    /// Applies an object with server-side apply.
    fn apply(
        &self,
        key: ResourceKey,
        object: DynamicObject,
        options: ApplyOptions,
    ) -> BoxFuture<'_, Result<DynamicObject, KubeError>>;

    /// Applies an object whose API resource must be discovered from its
    /// `apiVersion` and `kind`.
    ///
    /// This is used for the Argo CD installation manifests, which contain many
    /// kinds that are not part of the typed resource catalogue. The default
    /// implementation reports that dynamic apply is unsupported so existing
    /// test fakes do not need to implement it.
    fn apply_dynamic(
        &self,
        _object: DynamicObject,
        _options: ApplyOptions,
    ) -> BoxFuture<'_, Result<DynamicObject, KubeError>> {
        Box::pin(async {
            Err(KubeError::Request {
                message: "dynamic apply is not implemented by this KubeApi".to_owned(),
            })
        })
    }

    /// Fetches an object, returning `None` for HTTP 404.
    fn get(&self, key: ResourceKey) -> BoxFuture<'_, Result<Option<DynamicObject>, KubeError>>;

    /// Fetches an object by `apiVersion` and `kind`.
    ///
    /// The plural resource name is resolved with Kubernetes API discovery.
    /// Returns `None` for HTTP 404.
    fn get_object(
        &self,
        reference: ObjectReference,
    ) -> BoxFuture<'_, Result<Option<DynamicObject>, KubeError>>;

    /// Performs a GET through the Kubernetes API service proxy.
    fn service_proxy(&self, request: ProxyRequest) -> BoxFuture<'_, Result<String, KubeError>>;

    /// Lists objects.
    fn list(
        &self,
        resource: ResourceType,
        namespace: Option<String>,
        label_selector: Option<String>,
    ) -> BoxFuture<'_, Result<Vec<DynamicObject>, KubeError>>;

    /// Deletes an object, treating HTTP 404 as success.
    fn delete(
        &self,
        key: ResourceKey,
        options: DeleteOptions,
    ) -> BoxFuture<'_, Result<(), KubeError>>;

    /// Fetches pod container logs.
    fn logs(&self, request: LogRequest) -> BoxFuture<'_, Result<String, KubeError>>;

    /// Executes a command in a running container.
    ///
    /// The default implementation reports that exec is unsupported so test
    /// fakes that do not exercise it need no extra code.
    fn exec(&self, _request: ExecRequest) -> BoxFuture<'_, Result<ExecOutput, KubeError>> {
        Box::pin(async {
            Err(KubeError::Request {
                message: "exec is not implemented by this KubeApi".to_owned(),
            })
        })
    }
}
