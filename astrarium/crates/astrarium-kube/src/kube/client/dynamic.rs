//! Dynamic API discovery and object identity resolution.

use kube::Client;
use kube::Error as KubeClientError;
use kube::api::Api;
use kube::core::{DynamicObject, GroupVersionKind};
use kube::discovery;
use kube::discovery::Scope;

use crate::kube::{KubeError, ObjectReference};

/// A Kubernetes object identity resolved from a manifest or reference.
pub(super) struct DynamicTarget<'object> {
    api_version: &'object str,
    kind: &'object str,
    namespace: Option<&'object str>,
    name: &'object str,
}

impl<'object> DynamicTarget<'object> {
    /// Extracts the target identity from an object being applied.
    pub(super) fn from_object(object: &'object DynamicObject) -> Result<Self, KubeError> {
        let (api_version, kind) = object
            .types
            .as_ref()
            .map(|types| (types.api_version.as_str(), types.kind.as_str()))
            .ok_or_else(|| KubeError::request("dynamic apply object has no apiVersion/kind"))?;
        let name = object.metadata.name.as_deref().ok_or_else(|| {
            KubeError::request(format!("{api_version} {kind} has no metadata.name"))
        })?;
        Ok(Self {
            api_version,
            kind,
            namespace: object.metadata.namespace.as_deref(),
            name,
        })
    }

    /// Builds a target from an explicit object reference.
    pub(super) fn from_reference(reference: &'object ObjectReference) -> Self {
        Self {
            api_version: &reference.api_version,
            kind: &reference.kind,
            namespace: reference.namespace.as_deref(),
            name: &reference.name,
        }
    }

    /// Returns the target's object name.
    #[must_use]
    pub(super) const fn name(&self) -> &'object str {
        self.name
    }

    /// Builds the error for a failed request to this target.
    #[must_use]
    pub(super) fn api_object(&self, source: KubeClientError) -> KubeError {
        KubeError::api_object(self.api_version, self.kind, self.name, source)
    }

    /// Resolves the target's API resource through Kubernetes discovery.
    pub(super) async fn api(&self, client: &Client) -> Result<Api<DynamicObject>, KubeError> {
        let (group, version) = split_api_version(self.api_version)?;
        let gvk = GroupVersionKind::gvk(group, version, self.kind);
        let (api_resource, capabilities) =
            discovery::pinned_kind(client, &gvk)
                .await
                .map_err(|source| KubeError::Discovery {
                    api_version: self.api_version.to_owned(),
                    kind: self.kind.to_owned(),
                    source: Box::new(source),
                })?;
        match capabilities.scope {
            Scope::Namespaced => {
                let namespace =
                    self.namespace
                        .ok_or_else(|| KubeError::MissingObjectNamespace {
                            api_version: self.api_version.to_owned(),
                            kind: self.kind.to_owned(),
                        })?;
                Ok(Api::namespaced_with(
                    client.clone(),
                    namespace,
                    &api_resource,
                ))
            }
            Scope::Cluster => Ok(Api::all_with(client.clone(), &api_resource)),
        }
    }
}

fn split_api_version(api_version: &str) -> Result<(&str, &str), KubeError> {
    if api_version.starts_with('/') {
        return Err(KubeError::request(format!(
            "apiVersion {api_version:?} has no group"
        )));
    }
    let (group, version) = api_version
        .split_once('/')
        .map_or(("", api_version), |(group, version)| (group, version));
    if version.is_empty() {
        return Err(KubeError::request(format!(
            "apiVersion {api_version:?} has no version"
        )));
    }
    Ok((group, version))
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn dynamic_object(value: Value) -> DynamicObject {
        serde_json::from_value(value).expect("dynamic object")
    }

    #[test]
    fn splits_grouped_and_core_api_versions() {
        assert_eq!(split_api_version("v1").expect("core"), ("", "v1"));
        assert_eq!(
            split_api_version("argoproj.io/v1alpha1").expect("grouped"),
            ("argoproj.io", "v1alpha1")
        );
        assert!(split_api_version("/v1").is_err());
        assert!(split_api_version("").is_err());
        assert!(split_api_version("argoproj.io/").is_err());
    }

    #[test]
    fn extracts_target_identity_from_object() {
        let object = dynamic_object(serde_json::json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "Application",
            "metadata": {
                "name": "demo",
                "namespace": "argocd",
            },
        }));
        let target = DynamicTarget::from_object(&object).expect("target");
        assert_eq!(target.api_version, "argoproj.io/v1alpha1");
        assert_eq!(target.kind, "Application");
        assert_eq!(target.namespace, Some("argocd"));
        assert_eq!(target.name(), "demo");
    }

    #[test]
    fn rejects_dynamic_objects_without_type_metadata() {
        let mut object = dynamic_object(serde_json::json!({
            "apiVersion": "v1",
            "kind": "ConfigMap",
            "metadata": {"name": "settings"},
        }));
        object.types = None;
        let error = DynamicTarget::from_object(&object)
            .err()
            .expect("missing type metadata");
        assert_eq!(
            error.to_string(),
            "invalid Kubernetes API request: dynamic apply object has no apiVersion/kind"
        );
    }

    #[test]
    fn rejects_dynamic_objects_without_a_name() {
        let object = dynamic_object(serde_json::json!({
            "apiVersion": "v1",
            "kind": "ConfigMap",
            "metadata": {},
        }));
        let error = DynamicTarget::from_object(&object)
            .err()
            .expect("missing name");
        assert_eq!(
            error.to_string(),
            "invalid Kubernetes API request: v1 ConfigMap has no metadata.name"
        );
    }

    #[test]
    fn extracts_target_identity_from_reference() {
        let reference =
            ObjectReference::namespaced("argoproj.io/v1alpha1", "Application", "argocd", "demo");
        let target = DynamicTarget::from_reference(&reference);
        assert_eq!(target.api_version, "argoproj.io/v1alpha1");
        assert_eq!(target.kind, "Application");
        assert_eq!(target.namespace, Some("argocd"));
        assert_eq!(target.name(), "demo");

        let cluster_reference = ObjectReference::cluster("v1", "Namespace", "demo");
        let cluster_target = DynamicTarget::from_reference(&cluster_reference);
        assert_eq!(cluster_target.namespace, None);
    }
}
