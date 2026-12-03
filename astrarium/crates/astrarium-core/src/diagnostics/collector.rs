//! Kubernetes diagnostics collection.

use std::collections::BTreeMap;

use futures::StreamExt as _;
use jiff::Timestamp;
use k8s_openapi::api::core::v1::{Event, Pod};
use kube::core::DynamicObject;
use tracing::warn;

use astrarium_toolchain::redact;

use super::model::{
    AppDiagnostics, AppRequest, ArgoCdDiagnostics, ContainerDiagnostic, DiagnosticsReport,
    DiagnosticsRequest, EventDiagnostic, PodDiagnostic, ResourceDiagnostic,
};
use astrarium_kube::argocd::ApplicationStatus;
use astrarium_kube::kube::{APPLICATION, EVENT, KubeApi, LogRequest, POD, ResourceKey};
use astrarium_suite::types::{AppName, NamespaceName};

/// How many apps are collected at once.
const APP_COLLECTION_CONCURRENCY: usize = 4;

/// Collects best-effort failure diagnostics through [`KubeApi`].
///
/// A Kubernetes API failure never fails collection: diagnostics exist to
/// explain failures, so a missing object or an unreachable log endpoint is
/// logged and skipped.
pub struct DiagnosticsCollector<'a> {
    kube: &'a dyn KubeApi,
    argocd_namespace: String,
    log_tail_lines: u32,
    argo_log_tail_lines: u32,
    argo_error_limit: usize,
}

impl<'a> DiagnosticsCollector<'a> {
    /// Creates a collector for an Argo CD namespace.
    #[must_use]
    pub fn new(kube: &'a dyn KubeApi, argocd_namespace: impl Into<String>) -> Self {
        Self {
            kube,
            argocd_namespace: argocd_namespace.into(),
            log_tail_lines: 100,
            argo_log_tail_lines: 500,
            argo_error_limit: 30,
        }
    }

    /// Collects a report.
    ///
    /// Apps are processed concurrently with bounded parallelism and reported
    /// in name order. Pods, containers and events are sorted so repeated runs
    /// produce stable reports.
    pub async fn collect(&self, request: DiagnosticsRequest) -> DiagnosticsReport {
        let mut requests = request.apps;
        requests.sort_by(|left, right| left.app.as_str().cmp(right.app.as_str()));

        let mut collected: Vec<(usize, AppDiagnostics)> =
            futures::stream::iter(requests.iter().enumerate())
                .map(|(index, app)| async move { (index, self.collect_app(app).await) })
                .buffer_unordered(APP_COLLECTION_CONCURRENCY)
                .collect()
                .await;
        collected.sort_by_key(|(index, _)| *index);
        let apps = collected
            .into_iter()
            .map(|(_, app)| app)
            .collect::<Vec<_>>();
        let argocd = self.collect_argocd_errors().await;

        DiagnosticsReport {
            generated_at: Timestamp::now(),
            run_id: request.run_id,
            summary: redact::text(&request.summary),
            apps,
            argocd,
        }
    }

    async fn collect_app(&self, request: &AppRequest) -> AppDiagnostics {
        let status = self.application_status(&request.app).await;

        let pods = match self
            .kube
            .list(POD, Some(request.namespace.to_string()), None)
            .await
        {
            Ok(objects) => {
                let mut pods: Vec<PodDiagnostic> = objects.iter().filter_map(parse_pod).collect();
                pods.sort_by(|left, right| left.name.cmp(&right.name));
                for pod in &mut pods {
                    pod.containers
                        .sort_by(|left, right| left.name.cmp(&right.name));
                }
                pods
            }
            Err(error) => {
                warn!(app = %request.app, %error, "failed to list pods for diagnostics");
                Vec::new()
            }
        };

        let (logs, previous_logs) = self.collect_pod_logs(&request.namespace, &pods).await;

        let events = match self
            .kube
            .list(EVENT, Some(request.namespace.to_string()), None)
            .await
        {
            Ok(objects) => {
                let mut events: Vec<EventDiagnostic> =
                    objects.iter().filter_map(parse_event).collect();
                events.sort_by(compare_events);
                events
            }
            Err(error) => {
                warn!(app = %request.app, %error, "failed to list events for diagnostics");
                Vec::new()
            }
        };

        let resources = request
            .resources
            .iter()
            .map(|resource| ResourceDiagnostic {
                message: redact::text(&resource.message),
                ..resource.clone()
            })
            .collect();

        AppDiagnostics {
            app: Some(request.app.clone()),
            namespace: Some(request.namespace.to_string()),
            phase: request.phase.clone(),
            result: request.result,
            message: request.message.as_deref().map(redact::text),
            health: status
                .as_ref()
                .and_then(|status| status.health.as_ref())
                .and_then(|health| health.status.clone()),
            health_message: status
                .as_ref()
                .and_then(|status| status.health.as_ref())
                .and_then(|health| health.message.as_deref())
                .map(redact::text),
            sync: status
                .as_ref()
                .and_then(|status| status.sync.as_ref())
                .and_then(|sync| sync.status.clone()),
            revision: status
                .as_ref()
                .and_then(|status| status.sync.as_ref())
                .and_then(|sync| sync.revision.clone()),
            operation: status
                .as_ref()
                .and_then(|status| status.operation_state.as_ref())
                .map(|operation| operation.phase.clone()),
            operation_message: status
                .as_ref()
                .and_then(|status| status.operation_state.as_ref())
                .and_then(|operation| operation.message.as_deref())
                .map(redact::text),
            resources,
            pods,
            events,
            logs,
            previous_logs,
        }
    }

    async fn application_status(&self, app: &AppName) -> Option<ApplicationStatus> {
        let key = ResourceKey::namespaced(APPLICATION, self.argocd_namespace.clone(), app.as_str());
        match self.kube.get(key).await {
            Ok(Some(object)) => {
                serde_json::from_value::<ApplicationStatus>(object.data.get("status")?.clone()).ok()
            }
            Ok(None) => None,
            Err(error) => {
                warn!(app = %app, %error, "failed to read the Application for diagnostics");
                None
            }
        }
    }

    async fn collect_pod_logs(
        &self,
        namespace: &NamespaceName,
        pods: &[PodDiagnostic],
    ) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
        let mut logs = BTreeMap::new();
        let mut previous_logs = BTreeMap::new();

        for pod in pods {
            for container in &pod.containers {
                let key = format!("{namespace}/{}/{}", pod.name, container.name);
                if let Some(log) = self
                    .pod_logs(namespace, &pod.name, &container.name, false)
                    .await
                {
                    logs.insert(key.clone(), log);
                }
                if container.restart_count > 0
                    && let Some(log) = self
                        .pod_logs(namespace, &pod.name, &container.name, true)
                        .await
                {
                    previous_logs.insert(key, log);
                }
            }
        }

        (logs, previous_logs)
    }

    async fn pod_logs(
        &self,
        namespace: &NamespaceName,
        pod: &str,
        container: &str,
        previous: bool,
    ) -> Option<String> {
        let request = LogRequest {
            namespace: namespace.to_string(),
            pod: pod.to_owned(),
            container: Some(container.to_owned()),
            previous,
            tail_lines: self.log_tail_lines,
        };
        match self.kube.logs(request).await {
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

    async fn collect_argocd_errors(&self) -> ArgoCdDiagnostics {
        let mut diagnostics = ArgoCdDiagnostics::default();
        let objects = match self
            .kube
            .list(POD, Some(self.argocd_namespace.clone()), None)
            .await
        {
            Ok(objects) => objects,
            Err(error) => {
                warn!(%error, "failed to list Argo CD pods for diagnostics");
                return diagnostics;
            }
        };

        let mut pods: Vec<Pod> = objects
            .iter()
            .filter_map(|object| {
                serde_json::from_value::<Pod>(serde_json::to_value(object).ok()?).ok()
            })
            .collect();
        pods.sort_by(|left, right| left.metadata.name.cmp(&right.metadata.name));

        for pod in pods {
            let Some(name) = pod.metadata.name.clone() else {
                continue;
            };
            let target = if name.starts_with("argocd-application-controller") {
                &mut diagnostics.application_controller
            } else if name.starts_with("argocd-repo-server") {
                &mut diagnostics.repo_server
            } else {
                continue;
            };

            let containers: Vec<String> = pod.spec.as_ref().map_or_else(Vec::new, |spec| {
                spec.containers
                    .iter()
                    .map(|container| container.name.clone())
                    .collect()
            });
            for container in containers {
                let request = LogRequest {
                    namespace: self.argocd_namespace.clone(),
                    pod: name.clone(),
                    container: Some(container.clone()),
                    previous: false,
                    tail_lines: self.argo_log_tail_lines,
                };
                match self.kube.logs(request).await {
                    Ok(log) => {
                        for line in log.lines().filter(|line| is_error_line(line)) {
                            target.push(redact::text(&format!("{name}/{container}: {line}")));
                        }
                    }
                    Err(error) => {
                        warn!(
                            pod = %name,
                            %container,
                            %error,
                            "failed to read Argo CD logs for diagnostics"
                        );
                    }
                }
            }
            let excess = target.len().saturating_sub(self.argo_error_limit);
            if excess > 0 {
                target.drain(0..excess);
            }
        }

        diagnostics
    }
}

fn parse_pod(object: &DynamicObject) -> Option<PodDiagnostic> {
    let pod: Pod = serde_json::from_value(serde_json::to_value(object).ok()?).ok()?;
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
    state: Option<&k8s_openapi::api::core::v1::ContainerState>,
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

fn parse_event(object: &DynamicObject) -> Option<EventDiagnostic> {
    let event: Event = serde_json::from_value(serde_json::to_value(object).ok()?).ok()?;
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

fn compare_events(left: &EventDiagnostic, right: &EventDiagnostic) -> std::cmp::Ordering {
    left.last_timestamp
        .cmp(&right.last_timestamp)
        .then_with(|| left.namespace.cmp(&right.namespace))
        .then_with(|| left.name.cmp(&right.name))
}

fn is_error_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "\"level\":\"error\"",
        "\"level\":\"warn\"",
        "error",
        "invalid",
        "failed",
        "forbidden",
        "unable",
        "timeout",
        "timed out",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use crate::telemetry::RunResult;
    use astrarium_kube::kube::{ApplyOptions, DeleteOptions, KubeError, ResourceType};

    use super::*;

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
                match self.logs.lock().expect("logs lock").get(&key) {
                    Some(log) => Ok(log.clone()),
                    None => Err(KubeError::MissingNamespace { kind: "Pod" }),
                }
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
            (
                "alpha/alpha-pod/app/previous",
                "previous token=abcdef\n",
            ),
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
}
