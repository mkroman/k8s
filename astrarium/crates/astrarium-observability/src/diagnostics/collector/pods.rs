//! Pod, event and container log collection for diagnostics.
//!
//! Collection is best effort: every failed Kubernetes API call is logged and
//! skipped so diagnostics never fail the run.

use std::collections::BTreeMap;

use tracing::warn;

use astrarium_kube::kube::{EVENT, KubeApi, LogRequest, POD};
use astrarium_suite::{AppName, NamespaceName};
use astrarium_toolchain::redact;

use super::parse;
use crate::diagnostics::report::{EventDiagnostic, PodDiagnostic};

/// Lists the namespace's pods sorted by name, with each pod's containers
/// sorted by name.
pub(super) async fn collect_pods(
    kube: &dyn KubeApi,
    app: &AppName,
    namespace: &NamespaceName,
) -> Vec<PodDiagnostic> {
    let objects = match kube.list(POD, Some(namespace.to_string()), None).await {
        Ok(objects) => objects,
        Err(error) => {
            warn!(%app, %error, "failed to list pods for diagnostics");
            return Vec::new();
        }
    };
    let mut pods: Vec<PodDiagnostic> = objects.iter().filter_map(parse::parse_pod).collect();
    pods.sort_by(|left, right| left.name.cmp(&right.name));
    for pod in &mut pods {
        pod.containers
            .sort_by(|left, right| left.name.cmp(&right.name));
    }
    pods
}

/// Lists the namespace's events ordered oldest first, then by namespace and
/// name.
pub(super) async fn collect_events(
    kube: &dyn KubeApi,
    app: &AppName,
    namespace: &NamespaceName,
) -> Vec<EventDiagnostic> {
    let objects = match kube.list(EVENT, Some(namespace.to_string()), None).await {
        Ok(objects) => objects,
        Err(error) => {
            warn!(%app, %error, "failed to list events for diagnostics");
            return Vec::new();
        }
    };
    let mut events: Vec<EventDiagnostic> = objects.iter().filter_map(parse::parse_event).collect();
    events.sort_by(parse::compare_events);
    events
}

/// Collects current logs, plus previous logs for restarted containers.
///
/// Log keys are `<namespace>/<pod>/<container>`, and logs are redacted.
pub(super) async fn collect_pod_logs(
    kube: &dyn KubeApi,
    namespace: &NamespaceName,
    pods: &[PodDiagnostic],
    tail_lines: u32,
) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let mut logs = BTreeMap::new();
    let mut previous_logs = BTreeMap::new();

    for pod in pods {
        for container in &pod.containers {
            let key = format!("{namespace}/{}/{}", pod.name, container.name);
            // Current logs.
            if let Some(log) = pod_logs(
                kube,
                namespace,
                &pod.name,
                &container.name,
                false,
                tail_lines,
            )
            .await
            {
                logs.insert(key.clone(), log);
            }
            // Previous logs for restarted containers.
            if container.restart_count > 0
                && let Some(log) = pod_logs(
                    kube,
                    namespace,
                    &pod.name,
                    &container.name,
                    true,
                    tail_lines,
                )
                .await
            {
                previous_logs.insert(key, log);
            }
        }
    }

    (logs, previous_logs)
}

async fn pod_logs(
    kube: &dyn KubeApi,
    namespace: &NamespaceName,
    pod: &str,
    container: &str,
    previous: bool,
    tail_lines: u32,
) -> Option<String> {
    let request = LogRequest {
        namespace: namespace.to_string(),
        pod: pod.to_owned(),
        container: Some(container.to_owned()),
        previous,
        tail_lines,
    };
    match kube.logs(request).await {
        Ok(log) => Some(redact::text(&log)),
        Err(error) => {
            warn!(
                %namespace,
                pod,
                container,
                previous,
                %error,
                "failed to read container logs for diagnostics"
            );
            None
        }
    }
}
