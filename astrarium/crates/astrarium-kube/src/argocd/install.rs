//! Installing Argo CD into a test cluster.
//!
//! The repository keeps a headless Argo CD overlay in `hack/e2e/argocd`: the
//! controller and repo server are enabled, while the API server, DEX,
//! notifications and `ApplicationSet` controllers are scaled to zero. Astrarium
//! renders that overlay with `kustomize`, applies CRDs first, waits for them to
//! become established, then applies the remaining objects with server-side
//! apply.

use std::time::Duration;

use kube::core::DynamicObject;
use serde_json::Value;
use thiserror::Error;
use tracing::{debug, info};

use astrarium_suite::clock::Clock;
use astrarium_suite::documents::{DocumentError, split_kubernetes_documents};
use astrarium_suite::manifest::Manifest;
use astrarium_toolchain::command::{CommandError, CommandRunner, CommandSpec, Tool};

use crate::kube::{
    ApplyOptions, CUSTOM_RESOURCE_DEFINITION, DEPLOYMENT, KubeApi, KubeError, NAMESPACE,
    STATEFUL_SET, object,
};

mod wait;

/// An error while installing Argo CD.
#[derive(Debug, Error)]
pub enum InstallError {
    /// The kustomize command failed.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// The rendered overlay is not a sequence of Kubernetes objects.
    #[error(transparent)]
    Document(#[from] DocumentError),
    /// A manifest path could not be resolved.
    #[error(transparent)]
    ManifestPath(#[from] astrarium_suite::manifest::ManifestError),
    /// A Kubernetes API request failed.
    #[error(transparent)]
    Kube(#[from] KubeError),
    /// A rendered document is not a Kubernetes object.
    #[error("invalid Argo CD manifest: {0}")]
    Manifest(serde_json::Error),
    /// The control plane did not become ready before the timeout.
    #[error("timed out waiting for {what} after {timeout:?}")]
    Timeout {
        /// The component that did not become ready.
        what: String,
        /// The configured timeout.
        timeout: Duration,
    },
}

/// Installs Argo CD and waits for the controller and repo server.
///
/// `clock` supplies every wait, including the CRD and workload deadlines, so
/// tests can drive the installation without real time passing.
///
/// # Errors
///
/// Returns [`InstallError`] when kustomize fails, a manifest cannot be applied,
/// or the control plane does not become ready.
pub async fn install_argo_cd(
    runner: &dyn CommandRunner,
    api: &dyn KubeApi,
    manifest: &Manifest,
    clock: &dyn Clock,
) -> Result<(), InstallError> {
    let install_path = manifest.resolve_path(&manifest.argocd.install)?;
    info!(
        path = %install_path.display(),
        namespace = %manifest.argocd.namespace,
        "rendering the Argo CD installation"
    );

    let output = runner
        .run(
            CommandSpec::with_program(Tool::Kustomize, manifest.render.kustomize.clone())
                .arg("build")
                .arg(install_path.display().to_string())
                .cwd(&manifest.project.root)
                .timeout(manifest.render.timeout.get()),
        )
        .await?;

    // The Kustomize overlay sets the namespace on every object but does not
    // create it. The shell harness creates it explicitly before `kubectl
    // apply -k`; do the same before applying the ServiceAccounts.
    let namespace_object = object(NAMESPACE, None, manifest.argocd.namespace.as_str());
    api.apply_dynamic(namespace_object, ApplyOptions::default())
        .await?;

    let documents = split_kubernetes_documents(&output.stdout)?;
    let (crds, mut resources) = partition_objects(documents)?;

    apply_all(api, &crds).await?;
    wait::wait_for_crds(api, &crds, manifest.argocd.wait_timeout.get(), clock).await?;

    // Namespace and RBAC before workloads. Everything is server-side applied,
    // so the order only matters for controllers that observe partially
    // installed objects.
    resources.sort_by_key(|object| {
        object
            .types
            .as_ref()
            .map_or(u8::MAX, |types| apply_priority(&types.kind))
    });
    apply_all(api, &resources).await?;

    let namespace = manifest.argocd.namespace.as_str();
    let timeout = manifest.argocd.wait_timeout.get();
    for (resource, name) in [
        (DEPLOYMENT, "argocd-redis"),
        (DEPLOYMENT, "argocd-repo-server"),
        (STATEFUL_SET, "argocd-application-controller"),
    ] {
        wait::wait_for_workload(api, resource, namespace, name, timeout, clock).await?;
    }

    info!("Argo CD is ready");
    Ok(())
}

fn partition_objects(
    documents: impl IntoIterator<Item = Value>,
) -> Result<(Vec<DynamicObject>, Vec<DynamicObject>), InstallError> {
    let mut crds = Vec::new();
    let mut resources = Vec::new();
    for document in documents {
        let object: DynamicObject =
            serde_json::from_value(document).map_err(InstallError::Manifest)?;
        let kind = object
            .types
            .as_ref()
            .map_or_default(|types| types.kind.as_str());
        if kind == CUSTOM_RESOURCE_DEFINITION.kind {
            crds.push(object);
        } else {
            resources.push(object);
        }
    }
    Ok((crds, resources))
}

async fn apply_all(api: &dyn KubeApi, objects: &[DynamicObject]) -> Result<(), InstallError> {
    let options = ApplyOptions::default();
    for object in objects {
        let kind = object
            .types
            .as_ref()
            .map_or("<unknown>", |types| types.kind.as_str());
        let name = object.metadata.name.as_deref().unwrap_or("<unknown>");
        debug!(kind, name, "applying Argo CD resource");
        api.apply_dynamic(object.clone(), options.clone()).await?;
    }
    Ok(())
}

fn apply_priority(kind: &str) -> u8 {
    match kind {
        "Namespace" => 0,
        "ServiceAccount" => 1,
        "ConfigMap" | "Secret" => 2,
        "Service" => 3,
        "ClusterRole" | "ClusterRoleBinding" | "Role" | "RoleBinding" => 4,
        "Deployment" | "StatefulSet" | "DaemonSet" | "Job" => 6,
        _ => 5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partition_objects_separates_crds_from_resources() {
        let documents = vec![
            serde_json::json!({
                "apiVersion": "apps/v1",
                "kind": "Deployment",
                "metadata": {"name": "argocd-redis"},
            }),
            serde_json::json!({
                "apiVersion": "apiextensions.k8s.io/v1",
                "kind": "CustomResourceDefinition",
                "metadata": {"name": "applications.argoproj.io"},
            }),
        ];

        let (crds, resources) = partition_objects(documents).expect("partitioned");

        assert_eq!(crds.len(), 1);
        assert_eq!(
            crds[0].metadata.name.as_deref(),
            Some("applications.argoproj.io")
        );
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].metadata.name.as_deref(), Some("argocd-redis"));
    }

    #[test]
    fn partition_objects_rejects_non_object_documents() {
        let error =
            partition_objects([Value::String("not an object".to_owned())]).expect_err("rejected");
        assert!(matches!(error, InstallError::Manifest(_)));
    }

    #[test]
    fn apply_priority_is_stable() {
        assert!(apply_priority("Namespace") < apply_priority("ServiceAccount"));
        assert!(apply_priority("ServiceAccount") < apply_priority("Service"));
        assert!(apply_priority("Service") < apply_priority("Deployment"));
    }
}
