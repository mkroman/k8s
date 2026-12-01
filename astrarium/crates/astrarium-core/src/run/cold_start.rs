//! Cold-start preparation before the suite deploys its Applications.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::cluster::{ClusterHandle, KindCluster};
use crate::command::CommandRunner;
use crate::kube::{
    DAEMON_SET, DEPLOYMENT, DeleteOptions, JOB, KubeApi, NAMESPACE, POD, ResourceKey, ResourceType,
    STATEFUL_SET,
};
use crate::manifest::{AppSpec, Manifest};
use crate::plan::Plan;

use super::RunError;

/// Verifies containerd settings, clears stale probes and removes cached images
/// before any Application is applied.
pub(super) async fn prepare_cold_start_apps(
    manifest: &Manifest,
    plan: &Plan,
    cluster: &KindCluster<Arc<dyn CommandRunner>>,
    handle: &ClusterHandle,
    kube: &dyn KubeApi,
) -> Result<(), RunError> {
    let mut verified_containerd = false;
    for planned in &plan.apps {
        let app = manifest
            .app(planned.name.as_str())
            .ok_or_else(|| RunError::MissingApp(planned.name.to_string()))?;
        if app.requires_containerd_config && !verified_containerd {
            cluster.verify_containerd_config(&handle.name).await?;
            verified_containerd = true;
        }
        if app.stale_probe_resources.is_some() {
            clear_stale_probe_resources(kube, app).await?;
        }
        if app.requires_fresh_image {
            let image = fresh_image(manifest, app)?;
            cluster
                .remove_image_from_nodes(&handle.name, &image)
                .await?;
        }
    }
    Ok(())
}

fn fresh_image(manifest: &Manifest, app: &AppSpec) -> Result<String, RunError> {
    let path = manifest.resolve_path(&app.source.join("values-kind.yaml"))?;
    let source = std::fs::read_to_string(&path).map_err(|source| RunError::io(&path, source))?;
    let value: serde_json::Value = yaml_serde::from_str(&source)
        .map_err(|error| RunError::Config(format!("invalid {}: {error}", path.display())))?;
    value
        .pointer("/e2e/pullImage")
        .and_then(serde_json::Value::as_str)
        .filter(|image| !image.trim().is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            RunError::Config(format!(
                "app {} requires a fresh image but {} has no e2e.pullImage",
                app.name,
                path.display()
            ))
        })
}

async fn clear_stale_probe_resources(kube: &dyn KubeApi, app: &AppSpec) -> Result<(), RunError> {
    let Some(stale) = &app.stale_probe_resources else {
        return Ok(());
    };
    let namespace = stale.namespace.as_str();
    if kube
        .get(ResourceKey::cluster(NAMESPACE, namespace))
        .await?
        .is_none()
    {
        return Ok(());
    }

    for resource in &stale.resource_names {
        let (kind, name) = resource.split_once('/').ok_or_else(|| {
            RunError::Config(format!(
                "stale resource {resource:?} for {} must be kind/name",
                app.name
            ))
        })?;
        let resource_type = stale_resource_type(kind).ok_or_else(|| {
            RunError::Config(format!(
                "stale resource kind {kind:?} for {} is not supported",
                app.name
            ))
        })?;
        kube.delete(
            ResourceKey::namespaced(resource_type, namespace, name),
            DeleteOptions::default(),
        )
        .await?;
    }

    for selector in &stale.pod_label_selectors {
        let pods = kube
            .list(POD, Some(namespace.to_owned()), Some(selector.clone()))
            .await?;
        for pod in pods {
            let Some(name) = pod.metadata.name.clone() else {
                continue;
            };
            kube.delete(
                ResourceKey::namespaced(POD, namespace, name),
                DeleteOptions {
                    grace_period: Some(0),
                    ..DeleteOptions::default()
                },
            )
            .await?;
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let remaining = kube
                .list(POD, Some(namespace.to_owned()), Some(selector.clone()))
                .await?;
            if remaining.is_empty() {
                break;
            }
            if Instant::now() >= deadline {
                return Err(RunError::Config(format!(
                    "stale probe pods for {} did not terminate: {}",
                    app.name,
                    remaining
                        .iter()
                        .filter_map(|pod| pod.metadata.name.as_deref())
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    Ok(())
}

fn stale_resource_type(kind: &str) -> Option<ResourceType> {
    match kind.to_ascii_lowercase().as_str() {
        "daemonset" => Some(DAEMON_SET),
        "deployment" => Some(DEPLOYMENT),
        "job" => Some(JOB),
        "pod" => Some(POD),
        "statefulset" => Some(STATEFUL_SET),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::testing::test_manifest;
    use astrarium_test_support::FakeKubeApi;

    #[tokio::test]
    async fn stale_probe_resources_are_deleted_before_a_cold_start() {
        let manifest = test_manifest(
            r#"stale_probe_resources = { namespace = "demo", resource_names = ["deployment/demo"], pod_label_selectors = ["app=demo"] }"#,
        );
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new()
            .with_namespace("demo")
            .with_pod("demo", "probe-pod", 0, None);

        clear_stale_probe_resources(&kube, app)
            .await
            .expect("clean stale resources");

        let deletes = kube.deletes();
        assert_eq!(deletes.len(), 2, "{deletes:?}");
        assert!(
            deletes
                .iter()
                .any(|call| call.key.resource == DEPLOYMENT && call.key.name == "demo")
        );
        let pod_delete = deletes
            .iter()
            .find(|call| call.key.resource == POD && call.key.name == "probe-pod")
            .expect("pod delete");
        assert_eq!(pod_delete.options.grace_period, Some(0));
        assert_eq!(kube.pods().len(), 0);
    }

    #[tokio::test]
    async fn stale_probe_cleanup_is_a_noop_without_the_namespace() {
        let manifest = test_manifest(
            r#"stale_probe_resources = { namespace = "demo", resource_names = ["deployment/demo"] }"#,
        );
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new();

        clear_stale_probe_resources(&kube, app)
            .await
            .expect("missing namespace is ignored");

        assert!(kube.deletes().is_empty());
    }

    #[tokio::test]
    async fn stale_probe_cleanup_rejects_unknown_kinds() {
        let manifest = test_manifest(
            r#"stale_probe_resources = { namespace = "demo", resource_names = ["cronjob/demo"] }"#,
        );
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new().with_namespace("demo");

        let error = clear_stale_probe_resources(&kube, app)
            .await
            .expect_err("unsupported kind");

        assert!(error.to_string().contains("not supported"), "{error}");
        assert!(kube.deletes().is_empty());
    }
}
