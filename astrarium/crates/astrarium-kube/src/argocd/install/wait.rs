//! Readiness waits used while installing Argo CD.

use std::time::Duration;

use kube::core::DynamicObject;
use serde_json::Value;

use astrarium_suite::clock::Clock;
use astrarium_suite::poll::Poll;

use crate::kube as kube_api;
use crate::kube::{KubeApi, KubeError, ObjectReference, ResourceKey, ResourceType, STATEFUL_SET};

use super::InstallError;

/// The interval between `CustomResourceDefinition` readiness checks.
const CRD_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// The interval between workload readiness checks.
const WORKLOAD_POLL_INTERVAL: Duration = Duration::from_millis(500);

async fn wait_until_ready(
    poll: &Poll<'_>,
    timeout: Duration,
    interval: Duration,
    what: String,
    mut ready: impl AsyncFnMut() -> Result<bool, KubeError>,
) -> Result<(), InstallError> {
    match poll
        .until_some(interval, async || {
            ready().await.map(|ready| ready.then_some(()))
        })
        .await?
    {
        Some(()) => Ok(()),
        None => Err(InstallError::Timeout { what, timeout }),
    }
}

pub(super) async fn wait_for_crds(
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
        let reference =
            ObjectReference::cluster("apiextensions.k8s.io/v1", "CustomResourceDefinition", name);
        wait_until_ready(
            &poll,
            timeout,
            CRD_POLL_INTERVAL,
            format!("CustomResourceDefinition {name}"),
            async || {
                Ok(api
                    .get_object(reference.clone())
                    .await?
                    .is_some_and(|current| kube_api::condition_is_true(&current, "Established")))
            },
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn wait_for_workload(
    api: &dyn KubeApi,
    resource: ResourceType,
    namespace: &str,
    name: &str,
    timeout: Duration,
    clock: &dyn Clock,
) -> Result<(), InstallError> {
    let poll = Poll::new(clock, timeout);
    let key = ResourceKey::namespaced(resource, namespace, name);
    wait_until_ready(
        &poll,
        timeout,
        WORKLOAD_POLL_INTERVAL,
        format!("{}/{}", resource.kind, name),
        async || {
            Ok(api
                .get(key.clone())
                .await?
                .is_some_and(|object| workload_ready(resource, &object)))
        },
    )
    .await
}

fn workload_ready(resource: ResourceType, object: &DynamicObject) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    use crate::kube::DEPLOYMENT;

    fn dynamic_object(value: Value) -> DynamicObject {
        serde_json::from_value(value).expect("dynamic object")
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
}
