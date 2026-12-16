//! The production Kubernetes API client.
//!
//! Construction and the [`KubeApi`] implementation live here. Dynamic API
//! discovery and object identity live in `dynamic`, and pod exec stream
//! handling lives in `exec`.

mod dynamic;
mod exec;

use std::fmt;

use k8s_openapi::api::core::v1::Pod;
use kube::Client;
use kube::api::{Api, DeleteParams, ListParams, LogParams, Patch, PatchParams};
use kube::core::DynamicObject;

use astrarium_suite::BoxFuture;

use self::dynamic::DynamicTarget;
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
            let params = apply_patch_params(&options);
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
            let target = DynamicTarget::from_object(&object)?;
            let api = target.api(&self.client).await?;
            let params = apply_patch_params(&options);
            api.patch(target.name(), &params, &Patch::Apply(&object))
                .await
                .map_err(|source| target.api_object(source))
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
            let target = DynamicTarget::from_reference(&reference);
            let api = target.api(&self.client).await?;
            api.get_opt(target.name())
                .await
                .map_err(|source| target.api_object(source))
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
                    return Err(KubeError::request(format!(
                        "the {field} path segment {value:?} is invalid"
                    )));
                }
            }
            if request.path.contains(char::is_whitespace) {
                return Err(KubeError::request(
                    "the proxy path must not contain whitespace",
                ));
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
                .map_err(|error| KubeError::request(error.to_string()))?;
            self.client
                .request_text(http_request)
                .await
                .map_err(|source| {
                    KubeError::api_object(
                        "v1",
                        "Service",
                        format!("{}/{}:{}", request.namespace, request.service, request.port),
                        source,
                    )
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
        Box::pin(async move { exec::run(&self.client, request).await })
    }
}

fn apply_patch_params(options: &ApplyOptions) -> PatchParams {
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
    params
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_apply_patch_params_from_options() {
        let defaults = apply_patch_params(&ApplyOptions::default());
        assert_eq!(defaults.field_manager.as_deref(), Some("astrarium"));
        assert_eq!(
            defaults
                .field_validation
                .as_ref()
                .map(kube::api::ValidationDirective::as_str),
            Some("Strict")
        );
        assert!(defaults.force);
        assert!(!defaults.dry_run);

        let relaxed = apply_patch_params(&ApplyOptions {
            field_manager: "other".to_owned(),
            strict: false,
            dry_run: true,
            force: false,
        });
        assert_eq!(relaxed.field_manager.as_deref(), Some("other"));
        assert!(relaxed.field_validation.is_none());
        assert!(!relaxed.force);
        assert!(relaxed.dry_run);
    }
}
