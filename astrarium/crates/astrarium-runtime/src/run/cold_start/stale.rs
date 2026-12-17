//! Stale probe resource cleanup before a cold start.

use std::time::Duration;

use astrarium_kube::kube::{
    DAEMON_SET, DEPLOYMENT, DeleteOptions, JOB, KubeApi, KubeError, NAMESPACE, POD, ResourceKey,
    ResourceType, STATEFUL_SET,
};
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::AppSpec;
use astrarium_suite::poll::Poll;

use super::super::error::RunError;

/// Deletes configured resources and selected pods in an app's stale probe
/// namespace, waiting for the selected pods to terminate.
pub(super) async fn clear_stale_probe_resources(
    kube: &dyn KubeApi,
    app: &AppSpec,
    clock: &dyn Clock,
) -> Result<(), RunError> {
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
        let poll = Poll::new(clock, Duration::from_secs(60));
        let mut remaining_names = Vec::new();
        let finished = poll
            .until_some(
                Duration::from_secs(1),
                async || -> Result<Option<()>, KubeError> {
                    let remaining = kube
                        .list(POD, Some(namespace.to_owned()), Some(selector.clone()))
                        .await?;
                    if remaining.is_empty() {
                        Ok(Some(()))
                    } else {
                        remaining_names = remaining
                            .iter()
                            .filter_map(|pod| pod.metadata.name.as_deref())
                            .map(ToOwned::to_owned)
                            .collect();
                        Ok(None)
                    }
                },
            )
            .await?;
        if finished.is_none() {
            return Err(RunError::Config(format!(
                "stale probe pods for {} did not terminate: {}",
                app.name,
                remaining_names.join(", ")
            )));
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
    use std::time::Duration;

    use astrarium_test_support::{FakeClock, FakeKubeApi};

    use crate::run::testing;

    use super::*;

    #[tokio::test]
    async fn stale_probe_resources_are_deleted_before_a_cold_start() {
        let manifest = testing::test_manifest(
            r#"stale_probe_resources = { namespace = "demo", resource_names = ["deployment/demo"], pod_label_selectors = ["app=demo"] }"#,
        );
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new()
            .with_namespace("demo")
            .with_pod("demo", "probe-pod", 0, None);
        let clock = FakeClock::default();

        clear_stale_probe_resources(&kube, app, &clock)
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
        assert_eq!(clock.sleeps(), Vec::<Duration>::new());
    }

    #[tokio::test]
    async fn stale_probe_cleanup_is_a_noop_without_the_namespace() {
        let manifest = testing::test_manifest(
            r#"stale_probe_resources = { namespace = "demo", resource_names = ["deployment/demo"] }"#,
        );
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new();
        let clock = FakeClock::default();

        clear_stale_probe_resources(&kube, app, &clock)
            .await
            .expect("missing namespace is ignored");

        assert!(kube.deletes().is_empty());
        assert_eq!(clock.sleeps(), Vec::<Duration>::new());
    }

    #[tokio::test]
    async fn stale_probe_cleanup_rejects_unknown_kinds() {
        let manifest = testing::test_manifest(
            r#"stale_probe_resources = { namespace = "demo", resource_names = ["cronjob/demo"] }"#,
        );
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new().with_namespace("demo");
        let clock = FakeClock::default();

        let error = clear_stale_probe_resources(&kube, app, &clock)
            .await
            .expect_err("unsupported kind");

        assert!(error.to_string().contains("not supported"), "{error}");
        assert!(kube.deletes().is_empty());
        assert_eq!(clock.sleeps(), Vec::<Duration>::new());
    }

    #[tokio::test]
    async fn stale_probe_cleanup_sleeps_on_the_injected_clock() {
        let manifest = testing::test_manifest(
            r#"stale_probe_resources = { namespace = "demo", pod_label_selectors = ["app=demo"] }"#,
        );
        let app = manifest.app("demo").expect("app");
        let pod = astrarium_kube::kube::object(POD, Some("demo"), "probe-pod");
        let kube = FakeKubeApi::new()
            .with_namespace("demo")
            .push_pod_batch(vec![pod.clone()])
            .push_pod_batch(vec![pod]);
        let clock = FakeClock::default();

        clear_stale_probe_resources(&kube, app, &clock)
            .await
            .expect("clean stale resources");

        let deletes = kube.deletes();
        assert_eq!(deletes.len(), 1, "{deletes:?}");
        assert_eq!(deletes[0].key.resource, POD);
        assert_eq!(deletes[0].key.name, "probe-pod");
        assert_eq!(clock.sleeps(), vec![Duration::from_secs(1)]);
    }

    #[tokio::test]
    async fn stale_probe_cleanup_times_out_on_the_injected_clock() {
        let manifest = testing::test_manifest(
            r#"stale_probe_resources = { namespace = "demo", pod_label_selectors = ["app=demo"] }"#,
        );
        let app = manifest.app("demo").expect("app");
        // The empty first batch models an initial listing that finds no pod to
        // delete; the steady pod then stays visible to every poll.
        let kube = FakeKubeApi::new()
            .with_namespace("demo")
            .with_pod("demo", "probe-pod", 0, None)
            .push_pod_batch(Vec::new());
        let clock = FakeClock::default();

        let error = clear_stale_probe_resources(&kube, app, &clock)
            .await
            .expect_err("stale pod never terminates");

        assert!(
            error
                .to_string()
                .contains("stale probe pods for demo did not terminate: probe-pod"),
            "{error}"
        );
        assert_eq!(clock.sleep_count(), 60);
        assert_eq!(clock.total_slept(), Duration::from_secs(60));
    }
}
