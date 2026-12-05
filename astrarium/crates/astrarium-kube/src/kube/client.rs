//! The production Kubernetes API client.

use std::fmt;

use k8s_openapi::api::core::v1::Pod;
use kube::Client;
use kube::api::{Api, DeleteParams, ListParams, LogParams, Patch, PatchParams};
use kube::core::{DynamicObject, GroupVersionKind};
use kube::discovery::{Scope, pinned_kind};

use astrarium_suite::BoxFuture;

use super::api::KubeApi;
use super::error::{KubeError, is_not_found};
use super::resources::POD;
use super::spec::{
    ApplyOptions, DeleteOptions, ExecOutput, ExecRequest, LogRequest, ObjectReference,
    ProxyRequest, ResourceKey, ResourceType,
};

/// The production [`KubeApi`] implementation.
#[derive(Clone)]
pub struct KubeClient {
    client: Client,
}

impl fmt::Debug for KubeClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("KubeClient")
            .field("default_namespace", &self.client.default_namespace())
            .finish_non_exhaustive()
    }
}

impl KubeClient {
    /// Creates a client from an explicit kubeconfig path.
    ///
    /// # Errors
    ///
    /// Returns [`KubeError::Client`] when the kubeconfig cannot be read or the
    /// client cannot be constructed.
    pub async fn from_kubeconfig(path: impl AsRef<std::path::Path>) -> Result<Self, KubeError> {
        let kubeconfig =
            kube::config::Kubeconfig::read_from(path).map_err(|source| KubeError::Client {
                source: kube::Error::InferKubeconfig(source),
            })?;
        let config = kube::Config::from_custom_kubeconfig(
            kubeconfig,
            &kube::config::KubeConfigOptions::default(),
        )
        .await
        .map_err(|source| KubeError::Client {
            source: kube::Error::InferKubeconfig(source),
        })?;
        let client = Client::try_from(config).map_err(|source| KubeError::Client { source })?;
        Ok(Self { client })
    }

    /// Creates a client from an existing kube client.
    #[must_use]
    pub const fn new(client: Client) -> Self {
        Self { client }
    }

    fn api(
        &self,
        resource: ResourceType,
        namespace: Option<&str>,
    ) -> Result<Api<DynamicObject>, KubeError> {
        let api_resource = resource.api_resource();
        match (resource.namespaced, namespace) {
            (true, Some(namespace)) => Ok(Api::namespaced_with(
                self.client.clone(),
                namespace,
                &api_resource,
            )),
            (true, None) => Err(KubeError::MissingNamespace {
                kind: resource.kind,
            }),
            (false, _) => Ok(Api::all_with(self.client.clone(), &api_resource)),
        }
    }

    async fn exec_command(&self, request: ExecRequest) -> Result<ExecOutput, KubeError> {
        use tokio::io::AsyncReadExt as _;

        let api: Api<Pod> = Api::namespaced(self.client.clone(), &request.namespace);
        let mut params = kube::api::AttachParams::default().stdout(true).stderr(true);
        if let Some(container) = &request.container {
            params = params.container(container.clone());
        }
        let mut process = api
            .exec(&request.pod, request.command.clone(), &params)
            .await
            .map_err(|source| KubeError::api(POD.kind, request.pod.clone(), source))?;

        // Read streams to EOF before joining, then inspect the status
        // object. A non-zero exit is reported through the status, not as
        // a transport error.
        let status = process.take_status();
        let mut stdout = String::new();
        if let Some(mut reader) = process.stdout() {
            reader
                .read_to_string(&mut stdout)
                .await
                .map_err(|source| KubeError::Exec {
                    pod: request.pod.clone(),
                    message: source.to_string(),
                })?;
        }
        let mut stderr = String::new();
        if let Some(mut reader) = process.stderr() {
            reader
                .read_to_string(&mut stderr)
                .await
                .map_err(|source| KubeError::Exec {
                    pod: request.pod.clone(),
                    message: source.to_string(),
                })?;
        }
        // The remote-command protocol sends a Status object on success as
        // well as on failure, so inspect it instead of treating every
        // status as an error.
        let success = match status {
            Some(status) => match status.await {
                Some(status) if status.status.as_deref() == Some("Failure") => {
                    if stderr.is_empty() {
                        stderr = status.message.unwrap_or_default();
                    }
                    false
                }
                _ => true,
            },
            None => true,
        };
        process.join().await.map_err(|source| KubeError::Exec {
            pod: request.pod.clone(),
            message: source.to_string(),
        })?;
        Ok(ExecOutput {
            stdout,
            stderr,
            success,
        })
    }
}

impl KubeApi for KubeClient {
    fn apply(
        &self,
        key: ResourceKey,
        object: DynamicObject,
        options: ApplyOptions,
    ) -> BoxFuture<'_, Result<DynamicObject, KubeError>> {
        Box::pin(async move {
            let api = self.api(key.resource, key.namespace.as_deref())?;
            let mut params = PatchParams::apply(&options.field_manager);
            if options.strict {
                params = params.validation_strict();
            }
            if options.force {
                params = params.force();
            }
            if options.dry_run {
                params = params.dry_run();
            }
            api.patch(&key.name, &params, &Patch::Apply(&object))
                .await
                .map_err(|source| KubeError::api(key.resource.kind, key.name, source))
        })
    }

    fn apply_dynamic(
        &self,
        object: DynamicObject,
        options: ApplyOptions,
    ) -> BoxFuture<'_, Result<DynamicObject, KubeError>> {
        Box::pin(async move {
            let (api_version, kind) = object
                .types
                .as_ref()
                .map(|types| (types.api_version.clone(), types.kind.clone()))
                .ok_or_else(|| KubeError::Request {
                    message: "dynamic apply object has no apiVersion/kind".to_owned(),
                })?;
            let name = object
                .metadata
                .name
                .clone()
                .ok_or_else(|| KubeError::Request {
                    message: format!("{api_version} {kind} has no metadata.name"),
                })?;
            let namespace = object.metadata.namespace.clone();
            let (group, version) = split_api_version(&api_version)?;
            let gvk = GroupVersionKind::gvk(group, version, &kind);
            let (api_resource, capabilities) =
                pinned_kind(&self.client, &gvk)
                    .await
                    .map_err(|source| KubeError::Discovery {
                        api_version: api_version.clone(),
                        kind: kind.clone(),
                        source: Box::new(source),
                    })?;
            let api: Api<DynamicObject> = match capabilities.scope {
                Scope::Namespaced => {
                    let namespace =
                        namespace
                            .as_deref()
                            .ok_or_else(|| KubeError::MissingObjectNamespace {
                                api_version: api_version.clone(),
                                kind: kind.clone(),
                            })?;
                    Api::namespaced_with(self.client.clone(), namespace, &api_resource)
                }
                Scope::Cluster => Api::all_with(self.client.clone(), &api_resource),
            };
            let mut params = PatchParams::apply(&options.field_manager);
            if options.strict {
                params = params.validation_strict();
            }
            if options.force {
                params = params.force();
            }
            if options.dry_run {
                params = params.dry_run();
            }
            api.patch(&name, &params, &Patch::Apply(&object))
                .await
                .map_err(|source| KubeError::ApiObject {
                    api_version,
                    kind,
                    name,
                    source: Box::new(source),
                })
        })
    }

    fn get(&self, key: ResourceKey) -> BoxFuture<'_, Result<Option<DynamicObject>, KubeError>> {
        Box::pin(async move {
            let api = self.api(key.resource, key.namespace.as_deref())?;
            api.get_opt(&key.name)
                .await
                .map_err(|source| KubeError::api(key.resource.kind, key.name, source))
        })
    }

    fn get_object(
        &self,
        reference: ObjectReference,
    ) -> BoxFuture<'_, Result<Option<DynamicObject>, KubeError>> {
        Box::pin(async move {
            let (group, version) = split_api_version(&reference.api_version)?;
            let gvk = GroupVersionKind::gvk(group, version, &reference.kind);
            let (api_resource, capabilities) =
                pinned_kind(&self.client, &gvk)
                    .await
                    .map_err(|source| KubeError::Discovery {
                        api_version: reference.api_version.clone(),
                        kind: reference.kind.clone(),
                        source: Box::new(source),
                    })?;
            let api: Api<DynamicObject> = match capabilities.scope {
                Scope::Namespaced => {
                    let namespace = reference.namespace.as_deref().ok_or_else(|| {
                        KubeError::MissingObjectNamespace {
                            api_version: reference.api_version.clone(),
                            kind: reference.kind.clone(),
                        }
                    })?;
                    Api::namespaced_with(self.client.clone(), namespace, &api_resource)
                }
                Scope::Cluster => Api::all_with(self.client.clone(), &api_resource),
            };
            api.get_opt(&reference.name)
                .await
                .map_err(|source| KubeError::ApiObject {
                    api_version: reference.api_version,
                    kind: reference.kind,
                    name: reference.name,
                    source: Box::new(source),
                })
        })
    }

    fn service_proxy(&self, request: ProxyRequest) -> BoxFuture<'_, Result<String, KubeError>> {
        Box::pin(async move {
            for (field, value) in [
                ("namespace", request.namespace.as_str()),
                ("service", request.service.as_str()),
            ] {
                if value.is_empty()
                    || value.contains('/')
                    || value.contains('?')
                    || value.contains('#')
                {
                    return Err(KubeError::Request {
                        message: format!("the {field} path segment {value:?} is invalid"),
                    });
                }
            }
            if request.path.contains(char::is_whitespace) {
                return Err(KubeError::Request {
                    message: "the proxy path must not contain whitespace".to_owned(),
                });
            }
            let proxy_path = if request.path.starts_with('/') {
                request.path.clone()
            } else {
                format!("/{}", request.path)
            };
            let path = format!(
                "/api/v1/namespaces/{}/services/{}:{}/proxy{proxy_path}",
                request.namespace, request.service, request.port
            );
            let http_request = http::Request::get(&path)
                .header(http::header::ACCEPT, "application/json")
                .body(Vec::new())
                .map_err(|error| KubeError::Request {
                    message: error.to_string(),
                })?;
            self.client
                .request_text(http_request)
                .await
                .map_err(|source| KubeError::ApiObject {
                    api_version: "v1".to_owned(),
                    kind: "Service".to_owned(),
                    name: format!("{}/{}:{}", request.namespace, request.service, request.port),
                    source: Box::new(source),
                })
        })
    }

    fn list(
        &self,
        resource: ResourceType,
        namespace: Option<String>,
        label_selector: Option<String>,
    ) -> BoxFuture<'_, Result<Vec<DynamicObject>, KubeError>> {
        Box::pin(async move {
            let api = self.api(resource, namespace.as_deref())?;
            let mut params = ListParams::default();
            if let Some(selector) = &label_selector {
                params = params.labels(selector);
            }
            let list = api
                .list(&params)
                .await
                .map_err(|source| KubeError::api(resource.kind, "list", source))?;
            Ok(list.items)
        })
    }

    fn delete(
        &self,
        key: ResourceKey,
        options: DeleteOptions,
    ) -> BoxFuture<'_, Result<(), KubeError>> {
        Box::pin(async move {
            let api = self.api(key.resource, key.namespace.as_deref())?;
            let params = DeleteParams {
                propagation_policy: options.propagation,
                grace_period_seconds: options.grace_period,
                ..DeleteParams::default()
            };
            match api.delete(&key.name, &params).await {
                Ok(_) => Ok(()),
                Err(error) if is_not_found(&error) => Ok(()),
                Err(source) => Err(KubeError::api(key.resource.kind, key.name, source)),
            }
        })
    }

    fn logs(&self, request: LogRequest) -> BoxFuture<'_, Result<String, KubeError>> {
        Box::pin(async move {
            let api: Api<Pod> = Api::namespaced(self.client.clone(), &request.namespace);
            let params = LogParams {
                container: request.container,
                previous: request.previous,
                tail_lines: Some(i64::from(request.tail_lines)),
                ..LogParams::default()
            };
            api.logs(&request.pod, &params)
                .await
                .map_err(|source| KubeError::api(POD.kind, request.pod, source))
        })
    }

    fn exec(&self, request: ExecRequest) -> BoxFuture<'_, Result<ExecOutput, KubeError>> {
        Box::pin(async move {
            let pod = request.pod.clone();
            let timeout = request.timeout;
            tokio::time::timeout(timeout, self.exec_command(request))
                .await
                .map_err(|_| KubeError::Exec {
                    pod,
                    message: format!("command timed out after {timeout:?}"),
                })?
        })
    }
}

fn split_api_version(api_version: &str) -> Result<(&str, &str), KubeError> {
    if api_version.starts_with('/') {
        return Err(KubeError::Request {
            message: format!("apiVersion {api_version:?} has no group"),
        });
    }
    let (group, version) = api_version
        .split_once('/')
        .map_or(("", api_version), |(group, version)| (group, version));
    if version.is_empty() {
        return Err(KubeError::Request {
            message: format!("apiVersion {api_version:?} has no version"),
        });
    }
    Ok((group, version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_grouped_and_core_api_versions() {
        assert_eq!(split_api_version("v1").expect("core"), ("", "v1"));
        assert_eq!(
            split_api_version("argoproj.io/v1alpha1").expect("grouped"),
            ("argoproj.io", "v1alpha1")
        );
        assert!(split_api_version("/v1").is_err());
        assert!(split_api_version("").is_err());
    }
}
