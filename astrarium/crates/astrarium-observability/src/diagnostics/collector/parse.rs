//! Parsers for pods, events and Application status returned by the dynamic
//! Kubernetes API.

use std::cmp::Ordering;

use jiff::Timestamp;
use k8s_openapi::api::core::v1::{ContainerState, Event, Pod};
use kube::core::DynamicObject;
use serde::de::DeserializeOwned;

use astrarium_kube::argocd::ApplicationStatus;
use astrarium_toolchain::redact;

use crate::diagnostics::report::{ContainerDiagnostic, EventDiagnostic, PodDiagnostic};

/// Decodes a dynamic Kubernetes object through the same serde round-trip used
/// for typed objects.
fn decode_dynamic<T: DeserializeOwned>(object: &DynamicObject) -> Option<T> {
    let value = serde_json::to_value(object).ok()?;
    serde_json::from_value(value).ok()
}

/// Decodes a dynamic Pod object into a typed [`Pod`].
///
/// Returns `None` when the object cannot be decoded as a Pod.
pub(super) fn parse_pod_object(object: &DynamicObject) -> Option<Pod> {
    decode_dynamic(object)
}

/// Extracts the Argo CD status from a dynamic Application object.
///
/// Returns `None` when the object has no `status` field or the status cannot
/// be deserialized as an [`ApplicationStatus`].
pub(super) fn parse_application_status(object: &DynamicObject) -> Option<ApplicationStatus> {
    let status = object.data.get("status")?;
    serde_json::from_value::<ApplicationStatus>(status.clone()).ok()
}

/// Parses a dynamic Pod object into a [`PodDiagnostic`].
///
/// Returns `None` when the object is not a Pod or has no name.
pub(super) fn parse_pod(object: &DynamicObject) -> Option<PodDiagnostic> {
    let pod = parse_pod_object(object)?;
    let name = pod.metadata.name.clone()?;
    let namespace = pod.metadata.namespace.clone().unwrap_or_default();
    let phase = pod.status.as_ref().and_then(|status| status.phase.clone());
    let node = pod.spec.as_ref().and_then(|spec| spec.node_name.clone());

    let mut restarts = 0_i32;
    let mut containers = Vec::new();
    if let Some(statuses) = pod
        .status
        .as_ref()
        .and_then(|status| status.container_statuses.as_ref())
    {
        for status in statuses {
            let (state, reason, message, exit_code) = describe_state(status.state.as_ref());
            let (_, _, _, last_exit_code) = describe_state(status.last_state.as_ref());
            restarts = restarts.saturating_add(status.restart_count);
            containers.push(ContainerDiagnostic {
                name: status.name.clone(),
                ready: status.ready,
                restart_count: status.restart_count,
                state,
                reason,
                message: message.as_deref().map(redact::text),
                exit_code,
                last_exit_code,
            });
        }
    }

    Some(PodDiagnostic {
        namespace,
        name,
        phase,
        node,
        restarts,
        containers,
    })
}

fn describe_state(
    state: Option<&ContainerState>,
) -> (Option<String>, Option<String>, Option<String>, Option<i32>) {
    match state {
        Some(state) if state.running.is_some() => (Some("running".to_owned()), None, None, None),
        Some(state) if state.waiting.is_some() => {
            let waiting = state.waiting.as_ref();
            (
                Some("waiting".to_owned()),
                waiting.and_then(|waiting| waiting.reason.clone()),
                waiting.and_then(|waiting| waiting.message.clone()),
                None,
            )
        }
        Some(state) if state.terminated.is_some() => {
            let terminated = state.terminated.as_ref();
            (
                Some("terminated".to_owned()),
                terminated.and_then(|terminated| terminated.reason.clone()),
                terminated.and_then(|terminated| terminated.message.clone()),
                terminated.map(|terminated| terminated.exit_code),
            )
        }
        _ => (None, None, None, None),
    }
}

/// Parses a dynamic Event object into an [`EventDiagnostic`].
///
/// Returns `None` when the object is not an Event or has no name.
pub(super) fn parse_event(object: &DynamicObject) -> Option<EventDiagnostic> {
    let event: Event = decode_dynamic(object)?;
    let timestamp = event
        .last_timestamp
        .map(|time| time.0)
        .or_else(|| event.event_time.map(|time| time.0));
    Some(EventDiagnostic {
        namespace: event.metadata.namespace.clone(),
        name: event.metadata.name.clone()?,
        reason: event.reason.clone(),
        message: event.message.as_deref().map(redact::text),
        kind: event.involved_object.kind.clone(),
        object: event.involved_object.name.clone(),
        count: event.count,
        last_timestamp: timestamp.and_then(|time| time.to_string().parse::<Timestamp>().ok()),
    })
}

/// Orders events oldest first, then by namespace and name.
#[must_use]
pub(super) fn compare_events(left: &EventDiagnostic, right: &EventDiagnostic) -> Ordering {
    left.last_timestamp
        .cmp(&right.last_timestamp)
        .then_with(|| left.namespace.cmp(&right.namespace))
        .then_with(|| left.name.cmp(&right.name))
}
