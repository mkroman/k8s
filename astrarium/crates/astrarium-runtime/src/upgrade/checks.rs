//! Pod readiness, security-profile and PVC checks for the upgrade test.

use std::collections::BTreeMap;
use std::time::Duration;

use astrarium_kube::kube::{KubeApi, PERSISTENT_VOLUME_CLAIM, POD, condition_is_true};
use astrarium_suite::clock::Clock;
use astrarium_suite::poll::Poll;

use super::error::UpgradeError;

/// Waits for a Ready pod matching `selector` in `namespace`.
pub(super) async fn wait_for_ready_pod(
    kube: &dyn KubeApi,
    namespace: &str,
    selector: &str,
    timeout: Duration,
    clock: &dyn Clock,
) -> Result<kube::core::DynamicObject, UpgradeError> {
    let poll = Poll::new(clock, timeout);
    loop {
        let pods = kube
            .list(POD, Some(namespace.to_owned()), Some(selector.to_owned()))
            .await?;
        if let Some(pod) = pods.iter().find(|pod| pod_ready(pod)) {
            return Ok(pod.clone());
        }
        if poll.expired() {
            return Err(UpgradeError::Check(format!(
                "no Ready pod appeared for {selector} in {namespace} within {}s",
                timeout.as_secs()
            )));
        }
        poll.sleep(Duration::from_secs(2)).await;
    }
}

/// Waits for a Ready pod that is not the pod identified by `old_uid`.
pub(super) async fn wait_for_replacement_pod(
    kube: &dyn KubeApi,
    namespace: &str,
    selector: &str,
    old_uid: &str,
    timeout: Duration,
    clock: &dyn Clock,
) -> Result<kube::core::DynamicObject, UpgradeError> {
    let poll = Poll::new(clock, timeout);
    loop {
        let pods = kube
            .list(POD, Some(namespace.to_owned()), Some(selector.to_owned()))
            .await?;
        if let Some(pod) = pods.iter().find(|pod| {
            pod.metadata.uid.as_deref() != Some(old_uid)
                && pod.metadata.uid.is_some()
                && pod_ready(pod)
        }) {
            return Ok(pod.clone());
        }
        if poll.expired() {
            return Err(UpgradeError::Check(format!(
                "no replacement pod became Ready for {selector} in {namespace} within {}s",
                timeout.as_secs()
            )));
        }
        poll.sleep(Duration::from_secs(2)).await;
    }
}

fn pod_ready(pod: &kube::core::DynamicObject) -> bool {
    pod.data["status"]["phase"].as_str() == Some("Running") && condition_is_true(pod, "Ready")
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
    use super::pod_ready;
    use astrarium_kube::kube::{POD, object};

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
}
