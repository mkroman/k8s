//! Installing Argo CD into a test cluster.
//!
//! The repository keeps a headless Argo CD overlay in `hack/e2e/argocd`: the
//! controller and repo server are enabled, while the API server, DEX,
//! notifications and ApplicationSet controllers are scaled to zero. Astrarium
//! renders that overlay with `kustomize`, applies CRDs first, waits for them to
//! become established, then applies the remaining objects with server-side
//! apply.

use std::time::Duration;

use kube::core::DynamicObject;
use serde_json::Value;
use thiserror::Error;
use tracing::{debug, info};

use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::poll::Poll;
use astrarium_toolchain::command::{CommandError, CommandRunner, CommandSpec, Tool};
use astrarium_toolchain::render::{RenderError, split_kubernetes_documents};

use crate::kube::{
    ApplyOptions, CUSTOM_RESOURCE_DEFINITION, DEPLOYMENT, KubeApi, KubeError, NAMESPACE,
    ResourceKey, STATEFUL_SET, object,
};

/// An error while installing Argo CD.
#[derive(Debug, Error)]
pub enum InstallError {
    /// The kustomize command failed.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// The overlay could not be rendered.
    #[error(transparent)]
    Render(#[from] RenderError),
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

    apply_all(api, &crds).await?;
    wait_for_crds(api, &crds, manifest.argocd.wait_timeout.get(), clock).await?;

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

    wait_for_workload(
        api,
        DEPLOYMENT,
        manifest.argocd.namespace.as_str(),
        "argocd-redis",
        manifest.argocd.wait_timeout.get(),
        clock,
    )
    .await?;
    wait_for_workload(
        api,
        DEPLOYMENT,
        manifest.argocd.namespace.as_str(),
        "argocd-repo-server",
        manifest.argocd.wait_timeout.get(),
        clock,
    )
    .await?;
    wait_for_workload(
        api,
        STATEFUL_SET,
        manifest.argocd.namespace.as_str(),
        "argocd-application-controller",
        manifest.argocd.wait_timeout.get(),
        clock,
    )
    .await?;

    info!("Argo CD is ready");
    Ok(())
}

async fn apply_all(api: &dyn KubeApi, objects: &[DynamicObject]) -> Result<(), InstallError> {
    let options = ApplyOptions {
        field_manager: "astrarium".to_owned(),
        strict: true,
        dry_run: false,
        force: true,
    };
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

async fn wait_for_crds(
    api: &dyn KubeApi,
    crds: &[DynamicObject],
    timeout: Duration,
    clock: &dyn Clock,
) -> Result<(), InstallError> {
    let poll = Poll::new(clock, timeout);
    for crd in crds {
        let Some(name) = crd.metadata.name.as_deref() else {
            continue;
        };
        loop {
            let reference = crate::kube::ObjectReference::cluster(
                "apiextensions.k8s.io/v1",
                "CustomResourceDefinition",
                name,
            );
            if let Some(current) = api.get_object(reference).await?
                && condition_true(&current, "Established")
            {
                break;
            }
            if poll.expired() {
                return Err(InstallError::Timeout {
                    what: format!("CustomResourceDefinition {name}"),
                    timeout,
                });
            }
            poll.sleep(Duration::from_millis(250)).await;
        }
    }
    Ok(())
}

async fn wait_for_workload(
    api: &dyn KubeApi,
    resource: crate::kube::ResourceType,
    namespace: &str,
    name: &str,
    timeout: Duration,
    clock: &dyn Clock,
) -> Result<(), InstallError> {
    let poll = Poll::new(clock, timeout);
    loop {
        let key = ResourceKey::namespaced(resource, namespace, name);
        if let Some(object) = api.get(key).await?
            && workload_ready(resource, &object)
        {
            return Ok(());
        }
        if poll.expired() {
            return Err(InstallError::Timeout {
                what: format!("{}/{}", resource.kind, name),
                timeout,
            });
        }
        poll.sleep(Duration::from_millis(500)).await;
    }
}

fn workload_ready(resource: crate::kube::ResourceType, object: &DynamicObject) -> bool {
    let status = object.data.get("status").unwrap_or(&Value::Null);
    let replicas = status
        .get("availableReplicas")
        .or_else(|| status.get("readyReplicas"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if replicas >= 1 {
        return true;
    }
    resource == STATEFUL_SET
        && status
            .get("readyReplicas")
            .and_then(Value::as_u64)
            .is_some_and(|ready| ready >= 1)
}

fn condition_true(object: &DynamicObject, condition: &str) -> bool {
    object
        .data
        .pointer("/status/conditions")
        .and_then(Value::as_array)
        .is_some_and(|conditions| {
            conditions.iter().any(|entry| {
                entry.get("type").and_then(Value::as_str) == Some(condition)
                    && entry.get("status").and_then(Value::as_str) == Some("True")
            })
        })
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
    use tempfile::TempDir;

    use super::*;
    use crate::testing::{FakeClock, FakeCommandRunner, FakeKubeApi};

    const INSTALL_OUTPUT: &str = r"
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata:
  name: applications.argoproj.io
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: argocd-redis
  namespace: argocd
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: argocd-repo-server
  namespace: argocd
---
apiVersion: apps/v1
kind: StatefulSet
metadata:
  name: argocd-application-controller
  namespace: argocd
";

    fn install_manifest() -> (TempDir, Manifest) {
        let directory = tempfile::tempdir().expect("temp project");
        let manifest = Manifest::from_toml_str(
            r#"
[project]
name = "install-test"
root = "."

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []

[argocd]
install = "argocd"
wait_timeout = "10s"
"#,
            directory.path(),
        )
        .expect("manifest");
        (directory, manifest)
    }

    fn dynamic_object(value: Value) -> DynamicObject {
        serde_json::from_value(value).expect("dynamic object")
    }

    fn established_crd(name: &str) -> DynamicObject {
        dynamic_object(serde_json::json!({
            "apiVersion": "apiextensions.k8s.io/v1",
            "kind": "CustomResourceDefinition",
            "metadata": {"name": name},
            "status": {"conditions": [{"type": "Established", "status": "True"}]},
        }))
    }

    fn ready_deployment(name: &str) -> DynamicObject {
        dynamic_object(serde_json::json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {"name": name, "namespace": "argocd"},
            "status": {"availableReplicas": 1},
        }))
    }

    fn ready_stateful_set(name: &str) -> DynamicObject {
        dynamic_object(serde_json::json!({
            "apiVersion": "apps/v1",
            "kind": "StatefulSet",
            "metadata": {"name": name, "namespace": "argocd"},
            "status": {"readyReplicas": 1},
        }))
    }

    fn object_kind(object: &DynamicObject) -> Option<&str> {
        object.types.as_ref().map(|types| types.kind.as_str())
    }

    fn assert_timeout(error: InstallError, what: &str, timeout: Duration) {
        match error {
            InstallError::Timeout {
                what: actual,
                timeout: actual_timeout,
            } => {
                assert_eq!(actual, what);
                assert_eq!(actual_timeout, timeout);
            }
            other => panic!("expected a timeout, got {other:?}"),
        }
    }

    #[test]
    fn apply_priority_is_stable() {
        assert!(apply_priority("Namespace") < apply_priority("ServiceAccount"));
        assert!(apply_priority("ServiceAccount") < apply_priority("Service"));
        assert!(apply_priority("Service") < apply_priority("Deployment"));
    }

    #[test]
    fn condition_matching_requires_true() {
        let object: DynamicObject = serde_json::from_value(serde_json::json!({
            "apiVersion": "apiextensions.k8s.io/v1",
            "kind": "CustomResourceDefinition",
            "metadata": {"name": "applications.argoproj.io"},
            "status": {"conditions": [{"type": "Established", "status": "True"}]}
        }))
        .expect("object");
        assert!(condition_true(&object, "Established"));
        assert!(!condition_true(&object, "NamesAccepted"));
    }

    #[test]
    fn workload_ready_checks_available_and_ready_replicas() {
        let pending = dynamic_object(serde_json::json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {"name": "argocd-redis", "namespace": "argocd"},
            "status": {},
        }));
        let ready_deployment = ready_deployment("argocd-redis");
        let ready_stateful_set = ready_stateful_set("argocd-application-controller");

        assert!(workload_ready(DEPLOYMENT, &ready_deployment));
        assert!(workload_ready(STATEFUL_SET, &ready_stateful_set));
        assert!(!workload_ready(DEPLOYMENT, &pending));
        assert!(!workload_ready(STATEFUL_SET, &pending));
    }

    #[tokio::test]
    async fn install_applies_crds_first_and_waits_on_the_injected_clock() {
        let (_directory, manifest) = install_manifest();
        let runner = FakeCommandRunner::new();
        runner.push_output_for("build", INSTALL_OUTPUT);
        let kube = FakeKubeApi::new()
            .with_object_data(established_crd("applications.argoproj.io"))
            .with_object_data(ready_deployment("argocd-redis"))
            .with_object_data(ready_deployment("argocd-repo-server"))
            .with_object_data(ready_stateful_set("argocd-application-controller"));
        let clock = FakeClock::default();

        install_argo_cd(&runner, &kube, &manifest, &clock)
            .await
            .expect("install");

        assert_eq!(clock.sleep_count(), 0);

        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        let call = &calls[0];
        assert_eq!(call.tool, Some(Tool::Kustomize));
        assert_eq!(call.args.first().map(String::as_str), Some("build"));
        let install_path = manifest
            .resolve_path(&manifest.argocd.install)
            .expect("path");
        assert_eq!(
            call.args.get(1).map(String::as_str),
            Some(install_path.to_str().expect("utf-8 path"))
        );
        assert_eq!(call.cwd.as_deref(), Some(manifest.project.root.as_path()));

        let applied = kube.dynamic_applied();
        assert_eq!(applied.len(), 5);

        let namespace = applied.first().expect("namespace apply");
        assert_eq!(object_kind(&namespace.object), Some("Namespace"));
        assert_eq!(namespace.object.metadata.name.as_deref(), Some("argocd"));
        assert_eq!(namespace.options.field_manager, "astrarium");
        assert!(namespace.options.strict);

        let documents = &applied[1..];
        assert_eq!(
            object_kind(&documents.first().expect("crd apply").object),
            Some("CustomResourceDefinition")
        );
        let mut seen_non_crd = false;
        for call in documents {
            if object_kind(&call.object) == Some("CustomResourceDefinition") {
                assert!(!seen_non_crd, "CRDs must be applied before other objects");
            } else {
                seen_non_crd = true;
            }
        }

        let applied_names: Vec<(&str, Option<&str>)> = documents
            .iter()
            .map(|call| {
                (
                    object_kind(&call.object).unwrap_or("<unknown>"),
                    call.object.metadata.name.as_deref(),
                )
            })
            .collect();
        assert!(applied_names.contains(&("Deployment", Some("argocd-redis"))));
        assert!(applied_names.contains(&("Deployment", Some("argocd-repo-server"))));
        assert!(applied_names.contains(&("StatefulSet", Some("argocd-application-controller"))));
    }

    #[tokio::test]
    async fn wait_for_crds_times_out_on_the_injected_clock() {
        let timeout = Duration::from_secs(10);
        let clock = FakeClock::default();
        let crd = object(CUSTOM_RESOURCE_DEFINITION, None, "applications.argoproj.io");
        let kube = FakeKubeApi::new().with_object_data(dynamic_object(serde_json::json!({
            "apiVersion": "apiextensions.k8s.io/v1",
            "kind": "CustomResourceDefinition",
            "metadata": {"name": "applications.argoproj.io"},
            "status": {"conditions": [{"type": "Established", "status": "False"}]},
        })));

        let error = wait_for_crds(&kube, &[crd], timeout, &clock)
            .await
            .expect_err("crd timeout");

        assert_timeout(
            error,
            "CustomResourceDefinition applications.argoproj.io",
            timeout,
        );
        assert_eq!(clock.sleep_count(), 40);
        assert_eq!(clock.total_slept(), Duration::from_secs(10));
        assert_eq!(kube.object_gets(), 41);
    }

    #[tokio::test]
    async fn wait_for_workload_times_out_on_the_injected_clock() {
        let timeout = Duration::from_secs(10);
        let clock = FakeClock::default();
        let kube = FakeKubeApi::new().with_object_data(dynamic_object(serde_json::json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {"name": "argocd-redis", "namespace": "argocd"},
            "status": {"availableReplicas": 0},
        })));

        let error = wait_for_workload(&kube, DEPLOYMENT, "argocd", "argocd-redis", timeout, &clock)
            .await
            .expect_err("workload timeout");

        assert_timeout(error, "Deployment/argocd-redis", timeout);
        assert_eq!(clock.sleep_count(), 20);
        assert_eq!(clock.total_slept(), Duration::from_secs(10));
    }
}
