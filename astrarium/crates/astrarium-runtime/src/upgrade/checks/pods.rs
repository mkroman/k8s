//! Pod readiness polling for the upgrade test.

use std::time::Duration;

use kube::core::DynamicObject;

use astrarium_kube::kube as kube_api;
use astrarium_kube::kube::{KubeApi, KubeError, POD};
use astrarium_suite::clock::Clock;
use astrarium_suite::poll::Poll;

use crate::upgrade::error::UpgradeError;

/// The interval between pod readiness polls.
const POD_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Waits for a Ready pod matching `selector` in `namespace`.
///
/// # Errors
///
/// Returns [`UpgradeError::Kube`] when listing pods fails, or
/// [`UpgradeError::Check`] when no Ready pod appears before `timeout`.
pub(in crate::upgrade) async fn wait_for_ready_pod(
    kube: &dyn KubeApi,
    namespace: &str,
    selector: &str,
    timeout: Duration,
    clock: &dyn Clock,
) -> Result<DynamicObject, UpgradeError> {
    wait_for_pod(kube, namespace, selector, timeout, clock, pod_ready, || {
        format!(
            "no Ready pod appeared for {selector} in {namespace} within {}s",
            timeout.as_secs()
        )
    })
    .await
}

/// Waits for a Ready pod that is not the pod identified by `old_uid`.
///
/// # Errors
///
/// Returns [`UpgradeError::Kube`] when listing pods fails, or
/// [`UpgradeError::Check`] when no replacement pod becomes Ready before
/// `timeout`.
pub(in crate::upgrade) async fn wait_for_replacement_pod(
    kube: &dyn KubeApi,
    namespace: &str,
    selector: &str,
    old_uid: &str,
    timeout: Duration,
    clock: &dyn Clock,
) -> Result<DynamicObject, UpgradeError> {
    wait_for_pod(
        kube,
        namespace,
        selector,
        timeout,
        clock,
        |pod| replacement_pod_ready(pod, old_uid),
        || {
            format!(
                "no replacement pod became Ready for {selector} in {namespace} within {}s",
                timeout.as_secs()
            )
        },
    )
    .await
}

/// Lists pods until one satisfies `matches`, or builds `timeout_message` at the
/// deadline.
///
/// Kubernetes API errors propagate immediately; only an absent matching pod is
/// retried.
async fn wait_for_pod(
    kube: &dyn KubeApi,
    namespace: &str,
    selector: &str,
    timeout: Duration,
    clock: &dyn Clock,
    matches: impl Fn(&DynamicObject) -> bool + Send + Sync,
    timeout_message: impl FnOnce() -> String + Send,
) -> Result<DynamicObject, UpgradeError> {
    let poll = Poll::new(clock, timeout);
    let pod = poll
        .until_some(
            POD_POLL_INTERVAL,
            async || -> Result<Option<DynamicObject>, KubeError> {
                let pods = kube
                    .list(POD, Some(namespace.to_owned()), Some(selector.to_owned()))
                    .await?;
                Ok(pods.iter().find(|pod| matches(pod)).cloned())
            },
        )
        .await?;
    pod.ok_or_else(|| UpgradeError::Check(timeout_message()))
}

fn pod_ready(pod: &DynamicObject) -> bool {
    pod.data["status"]["phase"].as_str() == Some("Running")
        && kube_api::condition_is_true(pod, "Ready")
}

fn replacement_pod_ready(pod: &DynamicObject, old_uid: &str) -> bool {
    pod.metadata.uid.is_some() && pod.metadata.uid.as_deref() != Some(old_uid) && pod_ready(pod)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use kube::core::DynamicObject;

    use astrarium_kube::kube as kube_api;
    use astrarium_kube::kube::POD;
    use astrarium_test_support::{FakeClock, FakeKubeApi};

    fn pod(phase: &str, ready: &str) -> DynamicObject {
        let mut pod = kube_api::object(POD, Some("demo-rollout"), "demo-rollout-0");
        pod.data = serde_json::json!({
            "status": {
                "phase": phase,
                "conditions": [{"type": "Ready", "status": ready}],
            },
        });
        pod
    }

    #[test]
    fn pod_ready_accepts_a_running_pod_with_ready_true() {
        assert!(super::pod_ready(&pod("Running", "True")));
    }

    #[test]
    fn pod_ready_rejects_a_false_ready_condition() {
        assert!(!super::pod_ready(&pod("Running", "False")));
    }

    #[test]
    fn pod_ready_rejects_a_non_running_phase() {
        assert!(!super::pod_ready(&pod("Pending", "True")));
    }

    #[test]
    fn replacement_pod_ready_requires_a_new_ready_pod_with_a_uid() {
        let mut old = pod("Running", "True");
        old.metadata.uid = Some("old".to_owned());
        assert!(!super::replacement_pod_ready(&old, "old"));

        let mut replacement = pod("Running", "True");
        replacement.metadata.uid = Some("new".to_owned());
        assert!(super::replacement_pod_ready(&replacement, "old"));

        let mut missing_uid = pod("Running", "True");
        missing_uid.metadata.uid = None;
        assert!(!super::replacement_pod_ready(&missing_uid, "old"));

        let mut not_ready = pod("Running", "False");
        not_ready.metadata.uid = Some("new".to_owned());
        assert!(!super::replacement_pod_ready(&not_ready, "old"));
    }

    #[tokio::test]
    async fn ready_pod_wait_times_out_with_the_selector_and_namespace() {
        let kube = FakeKubeApi::new();
        let clock = FakeClock::default();

        let error = super::wait_for_ready_pod(
            &kube,
            "demo-rollout",
            "app=demo",
            Duration::from_secs(5),
            &clock,
        )
        .await
        .expect_err("timeout");

        assert_eq!(
            error.to_string(),
            "no Ready pod appeared for app=demo in demo-rollout within 5s"
        );
        assert_eq!(clock.sleeps(), vec![Duration::from_secs(2); 3]);
    }

    #[tokio::test]
    async fn replacement_pod_wait_ignores_the_old_pod() {
        let mut old = pod("Running", "True");
        old.metadata.uid = Some("old".to_owned());
        let kube = FakeKubeApi::new().push_pod_batch(vec![old]);
        let clock = FakeClock::default();

        let error = super::wait_for_replacement_pod(
            &kube,
            "demo-rollout",
            "app=demo",
            "old",
            Duration::from_secs(5),
            &clock,
        )
        .await
        .expect_err("timeout");

        assert_eq!(
            error.to_string(),
            "no replacement pod became Ready for app=demo in demo-rollout within 5s"
        );
        assert_eq!(clock.sleeps(), vec![Duration::from_secs(2); 3]);
    }
}
