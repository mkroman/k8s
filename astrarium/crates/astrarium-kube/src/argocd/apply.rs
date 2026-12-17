//! Server-side apply operations for Argo CD resources.

use kube::core::DynamicObject;
use serde::Serialize;
use serde_json::Value;

use astrarium_suite::manifest::NamespaceSpec;

use crate::kube::{
    APP_PROJECT, APPLICATION, ApplyOptions, KubeApi, NAMESPACE, ResourceKey, ResourceType,
};

use super::error::ArgoError;
use super::namespace as namespace_builder;
use super::resources::{AppProject, Application};

/// Applies a Namespace with server-side apply.
///
/// # Errors
///
/// Returns [`ArgoError`] when the object cannot be encoded or applied.
pub async fn apply_namespace(
    api: &dyn KubeApi,
    spec: &NamespaceSpec,
    options: ApplyOptions,
) -> Result<DynamicObject, ArgoError> {
    apply_object(
        api,
        &namespace_builder::namespace(spec),
        NAMESPACE,
        "Namespace",
        options,
    )
    .await
}

/// Applies an `AppProject` with server-side apply.
///
/// # Errors
///
/// Returns [`ArgoError`] when the object cannot be encoded or applied.
pub async fn apply_app_project(
    api: &dyn KubeApi,
    project: &AppProject,
    options: ApplyOptions,
) -> Result<DynamicObject, ArgoError> {
    apply_object(api, project, APP_PROJECT, "AppProject", options).await
}

/// Applies an Application with server-side apply.
///
/// # Errors
///
/// Returns [`ArgoError`] when the object cannot be encoded or applied.
pub async fn apply_application(
    api: &dyn KubeApi,
    application: &Application,
    options: ApplyOptions,
) -> Result<DynamicObject, ArgoError> {
    apply_object(api, application, APPLICATION, "Application", options).await
}

async fn apply_object<T: Serialize + Sync>(
    api: &dyn KubeApi,
    resource: &T,
    resource_type: ResourceType,
    kind: &'static str,
    options: ApplyOptions,
) -> Result<DynamicObject, ArgoError> {
    let value =
        serde_json::to_value(resource).map_err(|source| ArgoError::Encode { kind, source })?;
    let name = value
        .pointer("/metadata/name")
        .and_then(Value::as_str)
        .ok_or(ArgoError::MissingName { kind })?
        .to_owned();
    let namespace = value
        .pointer("/metadata/namespace")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    if resource_type.namespaced && namespace.is_none() {
        return Err(ArgoError::MissingNamespace { kind });
    }
    let object: DynamicObject =
        serde_json::from_value(value).map_err(|source| ArgoError::Encode { kind, source })?;
    let key = ResourceKey {
        resource: resource_type,
        namespace,
        name,
    };
    Ok(api.apply(key, object, options).await?)
}
