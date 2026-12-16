//! Pod readiness, security-profile and PVC checks for the upgrade test.

use std::collections::BTreeMap;
use std::time::Duration;

use astrarium_kube::kube::{KubeApi, KubeError, PERSISTENT_VOLUME_CLAIM, POD, condition_is_true};
use astrarium_suite::clock::Clock;
use astrarium_suite::poll::Poll;

use super::error::UpgradeError;

/// The interval between pod readiness polls.
const POD_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Waits for a Ready pod matching `selector` in `namespace`.
///
/// # Errors
///
/// Returns [`UpgradeError::Kube`] when listing pods fails, or
/// [`UpgradeError::Check`] when no Ready pod appears before `timeout`.
pub(super) async fn wait_for_ready_pod(
    kube: &dyn KubeApi,
    namespace: &str,
    selector: &str,
    timeout: Duration,
    clock: &dyn Clock,
) -> Result<kube::core::DynamicObject, UpgradeError> {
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
pub(super) async fn wait_for_replacement_pod(
    kube: &dyn KubeApi,
    namespace: &str,
    selector: &str,
    old_uid: &str,
    timeout: Duration,
    clock: &dyn Clock,
) -> Result<kube::core::DynamicObject, UpgradeError> {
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
    matches: impl Fn(&kube::core::DynamicObject) -> bool + Send + Sync,
    timeout_message: impl FnOnce() -> String + Send,
) -> Result<kube::core::DynamicObject, UpgradeError> {
    let poll = Poll::new(clock, timeout);
    let pod = poll
        .until_some(
            POD_POLL_INTERVAL,
            async || -> Result<Option<kube::core::DynamicObject>, KubeError> {
                let pods = kube
                    .list(POD, Some(namespace.to_owned()), Some(selector.to_owned()))
                    .await?;
                Ok(pods.iter().find(|pod| matches(pod)).cloned())
            },
        )
        .await?;
    pod.ok_or_else(|| UpgradeError::Check(timeout_message()))
}

fn pod_ready(pod: &kube::core::DynamicObject) -> bool {
    pod.data["status"]["phase"].as_str() == Some("Running") && condition_is_true(pod, "Ready")
}

fn replacement_pod_ready(pod: &kube::core::DynamicObject, old_uid: &str) -> bool {
    pod.metadata.uid.is_some() && pod.metadata.uid.as_deref() != Some(old_uid) && pod_ready(pod)
}

/// Returns the configured container name, or the pod's first container.
pub(super) fn container_name(
    pod: &kube::core::DynamicObject,
    configured: Option<&str>,
) -> Result<String, UpgradeError> {
    let containers = pod.data["spec"]["containers"]
        .as_array()
        .ok_or_else(|| UpgradeError::Check("the pod has no containers".to_owned()))?;
    if let Some(name) = configured {
        if containers
            .iter()
            .any(|container| container["name"].as_str() == Some(name))
        {
            return Ok(name.to_owned());
        }
        return Err(UpgradeError::Check(format!(
            "container {name:?} is not in the pod"
        )));
    }
    containers
        .first()
        .and_then(|container| container["name"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| UpgradeError::Check("the pod's first container has no name".to_owned()))
}

/// Verifies the pod satisfies the restricted security profile.
pub(super) fn check_restricted(
    pod: &kube::core::DynamicObject,
    container: &str,
) -> Result<(), UpgradeError> {
    let pod_spec = &pod.data["spec"];
    let pod_security = &pod_spec["securityContext"];
    let container = pod_spec["containers"]
        .as_array()
        .and_then(|containers| {
            containers
                .iter()
                .find(|candidate| candidate["name"].as_str() == Some(container))
        })
        .ok_or_else(|| UpgradeError::Check(format!("container {container:?} not found")))?;
    let container_security = &container["securityContext"];

    let mut failures = Vec::new();
    if pod_spec["automountServiceAccountToken"].as_bool() == Some(true) {
        failures.push("automountServiceAccountToken must not be true");
    }
    let run_as_non_root = pod_security["runAsNonRoot"].as_bool() == Some(true)
        || container_security["runAsNonRoot"].as_bool() == Some(true);
    if !run_as_non_root {
        failures.push("runAsNonRoot must be true");
    }
    if container_security["readOnlyRootFilesystem"].as_bool() != Some(true) {
        failures.push("readOnlyRootFilesystem must be true");
    }
    if container_security["allowPrivilegeEscalation"].as_bool() != Some(false) {
        failures.push("allowPrivilegeEscalation must be false");
    }
    let seccomp = pod_security["seccompProfile"]["type"]
        .as_str()
        .or_else(|| container_security["seccompProfile"]["type"].as_str());
    if seccomp != Some("RuntimeDefault") {
        failures.push("seccompProfile.type must be RuntimeDefault");
    }
    let drop = container_security["capabilities"]["drop"].as_array();
    if !drop.is_some_and(|drop| {
        drop.iter()
            .any(|capability| capability.as_str() == Some("ALL"))
    }) {
        failures.push("capabilities.drop must contain ALL");
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(UpgradeError::Check(format!(
            "the pod does not satisfy the restricted security profile: {}",
            failures.join("; ")
        )))
    }
}

/// Captures every PVC's identity and bind state in `namespace`.
pub(super) async fn pvc_snapshot(
    kube: &dyn KubeApi,
    namespace: &str,
) -> Result<BTreeMap<String, String>, UpgradeError> {
    let claims = kube
        .list(PERSISTENT_VOLUME_CLAIM, Some(namespace.to_owned()), None)
        .await?;
    let mut snapshot = BTreeMap::new();
    for claim in claims {
        let Some(name) = claim.metadata.name.clone() else {
            continue;
        };
        let uid = claim.metadata.uid.clone().unwrap_or_default();
        let phase = claim.data["status"]["phase"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        snapshot.insert(name, format!("{uid} {phase}"));
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use astrarium_kube::kube::{POD, object};
    use astrarium_test_support::{FakeClock, FakeKubeApi};

    use super::{pod_ready, replacement_pod_ready, wait_for_ready_pod, wait_for_replacement_pod};

    fn pod(phase: &str, ready: &str) -> kube::core::DynamicObject {
        let mut pod = object(POD, Some("demo-rollout"), "demo-rollout-0");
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
        assert!(pod_ready(&pod("Running", "True")));
    }

    #[test]
    fn pod_ready_rejects_a_false_ready_condition() {
        assert!(!pod_ready(&pod("Running", "False")));
    }

    #[test]
    fn pod_ready_rejects_a_non_running_phase() {
        assert!(!pod_ready(&pod("Pending", "True")));
    }

    #[test]
    fn replacement_pod_ready_requires_a_new_ready_pod_with_a_uid() {
        let mut old = pod("Running", "True");
        old.metadata.uid = Some("old".to_owned());
        assert!(!replacement_pod_ready(&old, "old"));

        let mut replacement = pod("Running", "True");
        replacement.metadata.uid = Some("new".to_owned());
        assert!(replacement_pod_ready(&replacement, "old"));

        let mut missing_uid = pod("Running", "True");
        missing_uid.metadata.uid = None;
        assert!(!replacement_pod_ready(&missing_uid, "old"));

        let mut not_ready = pod("Running", "False");
        not_ready.metadata.uid = Some("new".to_owned());
        assert!(!replacement_pod_ready(&not_ready, "old"));
    }

    #[tokio::test]
    async fn ready_pod_wait_times_out_with_the_selector_and_namespace() {
        let kube = FakeKubeApi::new();
        let clock = FakeClock::default();

        let error = wait_for_ready_pod(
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

        let error = wait_for_replacement_pod(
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
