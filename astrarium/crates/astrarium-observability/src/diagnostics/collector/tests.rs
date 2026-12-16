//! Collector tests.

use std::collections::BTreeMap;
use std::sync::Mutex;

use kube::core::DynamicObject;
use serde_json::json;

use astrarium_kube::argocd::{ApplicationStatus, HealthStatus, OperationState, SyncStatus};
use astrarium_kube::kube::{
    ApplyOptions, DeleteOptions, KubeApi, KubeError, LogRequest, ResourceKey, ResourceType,
};
use astrarium_suite::{AppName, NamespaceName};

use super::DiagnosticsCollector;
use super::app::ApplicationSummary;
use super::parse::{parse_event, parse_pod, parse_pod_object};
use crate::diagnostics::report::{AppRequest, DiagnosticsRequest, ResourceDiagnostic};
use crate::telemetry::RunResult;

#[derive(Default)]
struct FakeKube {
    applications: Vec<DynamicObject>,
    pods: BTreeMap<String, Vec<DynamicObject>>,
    events: BTreeMap<String, Vec<DynamicObject>>,
    logs: Mutex<BTreeMap<String, String>>,
}

impl FakeKube {
    fn with_logs(self, entries: &[(&str, &str)]) -> Self {
        let mut logs = self.logs.lock().expect("logs lock");
        for (key, value) in entries {
            logs.insert((*key).to_owned(), (*value).to_owned());
        }
        drop(logs);
        self
    }
}

fn log_key(namespace: &str, pod: &str, container: &str, previous: bool) -> String {
    format!(
        "{namespace}/{pod}/{container}{}",
        if previous { "/previous" } else { "" }
    )
}

impl KubeApi for FakeKube {
    fn apply(
        &self,
        _key: ResourceKey,
        _object: DynamicObject,
        _options: ApplyOptions,
    ) -> astrarium_suite::BoxFuture<'_, Result<DynamicObject, KubeError>> {
        Box::pin(async { panic!("apply is not used by diagnostics tests") })
    }

    fn get(
        &self,
        key: ResourceKey,
    ) -> astrarium_suite::BoxFuture<'_, Result<Option<DynamicObject>, KubeError>> {
        Box::pin(async move {
            Ok(self
                .applications
                .iter()
                .find(|object| {
                    object.metadata.name.as_deref() == Some(key.name.as_str())
                        && object.metadata.namespace.as_deref() == key.namespace.as_deref()
                })
                .cloned())
        })
    }

    fn get_object(
        &self,
        _reference: astrarium_kube::kube::ObjectReference,
    ) -> astrarium_suite::BoxFuture<'_, Result<Option<DynamicObject>, KubeError>> {
        Box::pin(async { Ok(None) })
    }

    fn service_proxy(
        &self,
        _request: astrarium_kube::kube::ProxyRequest,
    ) -> astrarium_suite::BoxFuture<'_, Result<String, KubeError>> {
        Box::pin(async { Ok(String::new()) })
    }

    fn list(
        &self,
        resource: ResourceType,
        namespace: Option<String>,
        _label_selector: Option<String>,
    ) -> astrarium_suite::BoxFuture<'_, Result<Vec<DynamicObject>, KubeError>> {
        Box::pin(async move {
            let namespace = namespace.unwrap_or_default();
            let objects = match resource.kind {
                "Pod" => self.pods.get(&namespace),
                "Event" => self.events.get(&namespace),
                _ => None,
            };
            Ok(objects.cloned().unwrap_or_default())
        })
    }

    fn delete(
        &self,
        _key: ResourceKey,
        _options: DeleteOptions,
    ) -> astrarium_suite::BoxFuture<'_, Result<(), KubeError>> {
        Box::pin(async { Ok(()) })
    }

    fn logs(
        &self,
        request: LogRequest,
    ) -> astrarium_suite::BoxFuture<'_, Result<String, KubeError>> {
        Box::pin(async move {
            let key = log_key(
                &request.namespace,
                &request.pod,
                request.container.as_deref().unwrap_or("-"),
                request.previous,
            );
            self.logs.lock().expect("logs lock").get(&key).map_or_else(
                || Err(KubeError::MissingNamespace { kind: "Pod" }),
                |log| Ok(log.clone()),
            )
        })
    }
}

fn app_object() -> DynamicObject {
    serde_json::from_value(json!({
        "apiVersion": "argoproj.io/v1alpha1",
        "kind": "Application",
        "metadata": {"name": "alpha", "namespace": "argocd"},
        "status": {
            "health": {"status": "Degraded", "message": "token=abc"},
            "sync": {"status": "OutOfSync", "revision": "rev-1"},
            "operationState": {
                "phase": "Failed",
                "message": "password=hunter2"
            }
        }
    }))
    .expect("application object")
}

fn pod_object(namespace: &str, name: &str) -> DynamicObject {
    serde_json::from_value(json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {"name": name, "namespace": namespace},
        "spec": {
            "nodeName": "worker",
            "containers": [{"name": "app"}, {"name": "sidecar"}]
        },
        "status": {
            "phase": "Running",
            "containerStatuses": [
                {
                    "name": "sidecar",
                    "ready": true,
                    "restartCount": 0,
                    "state": {"running": {}}
                },
                {
                    "name": "app",
                    "ready": false,
                    "restartCount": 3,
                    "state": {
                        "waiting": {
                            "reason": "CrashLoopBackOff",
                            "message": "PASSWORD=hunter2"
                        }
                    },
                    "lastState": {
                        "terminated": {"exitCode": 137, "reason": "Error"}
                    }
                }
            ]
        }
    }))
    .expect("pod object")
}

fn event_object(name: &str, timestamp: &str, message: &str) -> DynamicObject {
    serde_json::from_value(json!({
        "apiVersion": "v1",
        "kind": "Event",
        "metadata": {"name": name, "namespace": "alpha"},
        "involvedObject": {"kind": "Pod", "name": "alpha-pod"},
        "reason": "BackOff",
        "message": message,
        "count": 4,
        "lastTimestamp": timestamp
    }))
    .expect("event object")
}

fn argo_pod(name: &str, container: &str) -> DynamicObject {
    serde_json::from_value(json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {"name": name, "namespace": "argocd"},
        "spec": {"containers": [{"name": container}]},
        "status": {"phase": "Running"}
    }))
    .expect("argo pod object")
}

fn fake_kube() -> FakeKube {
    let mut pods = BTreeMap::new();
    pods.insert("alpha".to_owned(), vec![pod_object("alpha", "alpha-pod")]);
    pods.insert(
        "argocd".to_owned(),
        vec![
            argo_pod("argocd-repo-server-abc", "argocd-repo-server"),
            argo_pod(
                "argocd-application-controller-0",
                "argocd-application-controller",
            ),
        ],
    );

    let mut events = BTreeMap::new();
    events.insert(
        "alpha".to_owned(),
        vec![
            event_object("event-b", "2026-01-01T00:00:02Z", "token=abc happened"),
            event_object("event-a", "2026-01-01T00:00:01Z", "ordinary event"),
        ],
    );

    FakeKube {
        applications: vec![app_object()],
        pods,
        events,
        logs: Mutex::new(BTreeMap::new()),
    }
    .with_logs(&[
        (
            "alpha/alpha-pod/app",
            "started\nPASSWORD=hunter2\nstill running\n",
        ),
        ("alpha/alpha-pod/app/previous", "previous token=abcdef\n"),
        ("alpha/alpha-pod/sidecar", "sidecar is healthy\n"),
        (
            "argocd/argocd-application-controller-0/argocd-application-controller",
            "{\"level\":\"info\",\"msg\":\"ordinary line\"}\n{\"level\":\"error\",\"msg\":\"failed to sync\"}\n",
        ),
        (
            "argocd/argocd-repo-server-abc/argocd-repo-server",
            "generated manifest\ninvalid chart: timeout\n",
        ),
    ])
}

fn request() -> DiagnosticsRequest {
    DiagnosticsRequest::new("run-1", "alpha failed: token=abc").with_app(
        AppRequest::new(
            AppName::new("alpha").expect("app"),
            NamespaceName::new("alpha").expect("namespace"),
            "wait",
            RunResult::Failure,
        )
        .with_message("password=hunter2")
        .with_resources(vec![ResourceDiagnostic {
            api_version: "v1".to_owned(),
            kind: "Secret".to_owned(),
            namespace: Some("alpha".to_owned()),
            name: "credentials".to_owned(),
            message: "token=shhh".to_owned(),
        }]),
    )
}

#[test]
fn parse_pod_object_decodes_pods_and_rejects_malformed_objects() {
    let valid = argo_pod("alpha-pod", "app");
    let pod = parse_pod_object(&valid).expect("decoded pod");
    assert_eq!(pod.metadata.name.as_deref(), Some("alpha-pod"));

    let malformed_pod: DynamicObject = serde_json::from_value(json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {"name": "alpha-pod"},
        "spec": "not-a-spec"
    }))
    .expect("malformed pod object");
    assert!(parse_pod_object(&malformed_pod).is_none());
    assert!(parse_pod(&malformed_pod).is_none());

    let malformed_event: DynamicObject = serde_json::from_value(json!({
        "apiVersion": "v1",
        "kind": "Event",
        "metadata": {"name": "event-a"},
        "involvedObject": "not-an-object"
    }))
    .expect("malformed event object");
    assert!(parse_event(&malformed_event).is_none());

    let unnamed: DynamicObject = serde_json::from_value(json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {}
    }))
    .expect("unnamed pod object");
    assert!(parse_pod_object(&unnamed).is_some());
    assert!(parse_pod(&unnamed).is_none());
}

#[test]
fn application_summary_extracts_healthy_synced_status() {
    let status = ApplicationStatus {
        health: Some(HealthStatus {
            status: Some("Healthy".to_owned()),
            message: None,
        }),
        sync: Some(SyncStatus {
            status: Some("Synced".to_owned()),
            revision: Some("rev-1".to_owned()),
        }),
        operation_state: None,
    };

    let summary = ApplicationSummary::from(Some(&status));

    assert_eq!(summary.health.as_deref(), Some("Healthy"));
    assert_eq!(summary.health_message, None);
    assert_eq!(summary.sync.as_deref(), Some("Synced"));
    assert_eq!(summary.revision.as_deref(), Some("rev-1"));
    assert_eq!(summary.operation, None);
    assert_eq!(summary.operation_message, None);
}

#[test]
fn application_summary_handles_missing_fields() {
    assert_eq!(
        ApplicationSummary::from(None),
        ApplicationSummary::default()
    );

    let status = ApplicationStatus {
        health: Some(HealthStatus {
            status: Some("Progressing".to_owned()),
            message: None,
        }),
        sync: Some(SyncStatus {
            status: Some("Synced".to_owned()),
            revision: None,
        }),
        operation_state: None,
    };

    let summary = ApplicationSummary::from(Some(&status));

    assert_eq!(summary.health.as_deref(), Some("Progressing"));
    assert_eq!(summary.health_message, None);
    assert_eq!(summary.sync.as_deref(), Some("Synced"));
    assert_eq!(summary.revision, None);
    assert_eq!(summary.operation, None);
    assert_eq!(summary.operation_message, None);

    let empty = ApplicationStatus::default();
    assert_eq!(
        ApplicationSummary::from(Some(&empty)),
        ApplicationSummary::default()
    );
}

#[test]
fn application_summary_redacts_messages() {
    let status = ApplicationStatus {
        health: Some(HealthStatus {
            status: Some("Degraded".to_owned()),
            message: Some("token=health-secret".to_owned()),
        }),
        sync: Some(SyncStatus {
            status: Some("OutOfSync".to_owned()),
            revision: Some("rev-1".to_owned()),
        }),
        operation_state: Some(OperationState {
            phase: "Failed".to_owned(),
            message: Some("password=operation-secret".to_owned()),
            ..OperationState::default()
        }),
    };

    let summary = ApplicationSummary::from(Some(&status));

    assert_eq!(summary.health.as_deref(), Some("Degraded"));
    assert_eq!(summary.health_message.as_deref(), Some("token=<redacted>"));
    assert_eq!(summary.sync.as_deref(), Some("OutOfSync"));
    assert_eq!(summary.revision.as_deref(), Some("rev-1"));
    assert_eq!(summary.operation.as_deref(), Some("Failed"));
    assert_eq!(
        summary.operation_message.as_deref(),
        Some("password=<redacted>")
    );
}

#[tokio::test]
async fn collects_sorted_redacted_diagnostics() {
    let kube = fake_kube();
    let report = DiagnosticsCollector::new(&kube, "argocd")
        .collect(request())
        .await;

    assert_eq!(report.apps.len(), 1);
    let app = &report.apps[0];
    assert_eq!(app.namespace.as_deref(), Some("alpha"));
    assert_eq!(app.result, RunResult::Failure);
    assert_eq!(app.health.as_deref(), Some("Degraded"));
    assert_eq!(app.sync.as_deref(), Some("OutOfSync"));
    assert_eq!(app.operation.as_deref(), Some("Failed"));
    assert_eq!(app.revision.as_deref(), Some("rev-1"));
    assert!(!app.message.as_deref().unwrap_or("").contains("hunter2"));
    assert!(!app.health_message.as_deref().unwrap_or("").contains("abc"));
    assert!(
        !app.operation_message
            .as_deref()
            .unwrap_or("")
            .contains("hunter2")
    );
    assert!(!app.resources[0].message.contains("shhh"));

    assert_eq!(app.pods.len(), 1);
    let pod = &app.pods[0];
    assert_eq!(pod.name, "alpha-pod");
    assert_eq!(pod.node.as_deref(), Some("worker"));
    assert_eq!(pod.restarts, 3);
    assert_eq!(pod.containers[0].name, "app");
    assert_eq!(pod.containers[1].name, "sidecar");
    assert_eq!(pod.containers[0].state.as_deref(), Some("waiting"));
    assert_eq!(
        pod.containers[0].reason.as_deref(),
        Some("CrashLoopBackOff")
    );
    assert_eq!(pod.containers[0].exit_code, None);
    assert_eq!(pod.containers[0].last_exit_code, Some(137));
    assert!(
        !pod.containers[0]
            .message
            .as_deref()
            .unwrap_or("")
            .contains("hunter2")
    );

    assert_eq!(app.events.len(), 2);
    assert_eq!(app.events[0].name, "event-a");
    assert_eq!(app.events[1].name, "event-b");
    assert!(
        !app.events[1]
            .message
            .as_deref()
            .unwrap_or("")
            .contains("abc")
    );

    let current = app
        .logs
        .get("alpha/alpha-pod/app")
        .expect("current app log");
    assert!(!current.contains("hunter2"));
    let previous = app
        .previous_logs
        .get("alpha/alpha-pod/app")
        .expect("previous app log");
    assert!(!previous.contains("abcdef"));
    assert!(
        app.logs
            .get("alpha/alpha-pod/sidecar")
            .is_some_and(|log| log.contains("healthy"))
    );

    assert_eq!(report.argocd.application_controller.len(), 1);
    assert!(report.argocd.application_controller[0].contains("failed to sync"));
    assert_eq!(report.argocd.repo_server.len(), 1);
    assert!(report.argocd.repo_server[0].contains("invalid chart"));
}

#[tokio::test]
async fn collection_is_deterministic_apart_from_the_timestamp() {
    let kube = fake_kube();
    let collector = DiagnosticsCollector::new(&kube, "argocd");
    let first = collector.collect(request()).await;
    let second = collector.collect(request()).await;

    let mut first = serde_json::to_value(first).expect("first JSON");
    let mut second = serde_json::to_value(second).expect("second JSON");
    first
        .as_object_mut()
        .expect("report object")
        .remove("generated_at");
    second
        .as_object_mut()
        .expect("report object")
        .remove("generated_at");
    assert_eq!(first, second);
}
