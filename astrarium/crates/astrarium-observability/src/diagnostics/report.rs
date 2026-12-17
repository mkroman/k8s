//! The diagnostics report model.
//!
//! These types are the serialized contract of `diagnostics.json`. Field names
//! and values are stable; the collector populates them and the renderer and CI
//! publisher consume them.

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::telemetry::RunResult;
use astrarium_suite::{AppName, NamespaceName};

/// A diagnostics bundle for one run.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiagnosticsReport {
    /// When the report was generated.
    pub generated_at: Timestamp,
    /// The run ID.
    pub run_id: String,
    /// A one-line result summary.
    pub summary: String,
    /// Per-app diagnostics.
    #[serde(default)]
    pub apps: Vec<AppDiagnostics>,
    /// Argo CD controller and repo-server error lines.
    #[serde(default)]
    pub argocd: ArgoCdDiagnostics,
}

/// Argo CD control-plane error lines.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ArgoCdDiagnostics {
    /// Error-shaped lines from the application controller.
    pub application_controller: Vec<String>,
    /// Error-shaped lines from the repo server.
    pub repo_server: Vec<String>,
}

/// Diagnostics for one app.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppDiagnostics {
    /// The app name.
    pub app: Option<AppName>,
    /// The app namespace.
    pub namespace: Option<String>,
    /// The phase that failed or completed.
    pub phase: String,
    /// The task result.
    pub result: RunResult,
    /// A human-readable message.
    pub message: Option<String>,
    /// Argo CD health status.
    pub health: Option<String>,
    /// A health message from Argo CD.
    pub health_message: Option<String>,
    /// Argo CD sync status.
    pub sync: Option<String>,
    /// The revision Argo CD last synced.
    pub revision: Option<String>,
    /// The Argo CD operation phase.
    pub operation: Option<String>,
    /// A message from the last Argo CD operation.
    pub operation_message: Option<String>,
    /// Rendered resource identities that failed to apply.
    #[serde(default)]
    pub resources: Vec<ResourceDiagnostic>,
    /// Pods in the app namespace.
    #[serde(default)]
    pub pods: Vec<PodDiagnostic>,
    /// Kubernetes events, already redacted and sorted.
    #[serde(default)]
    pub events: Vec<EventDiagnostic>,
    /// Bounded current container logs keyed by `namespace/pod/container`.
    #[serde(default)]
    pub logs: BTreeMap<String, String>,
    /// Bounded logs from the previous container instance.
    #[serde(default)]
    pub previous_logs: BTreeMap<String, String>,
}

/// A resource that could not be applied.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResourceDiagnostic {
    /// `apiVersion`.
    pub api_version: String,
    /// `kind`.
    pub kind: String,
    /// The namespace.
    pub namespace: Option<String>,
    /// The object name.
    pub name: String,
    /// The API error message.
    pub message: String,
}

/// A pod's state.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PodDiagnostic {
    /// The namespace.
    pub namespace: String,
    /// The pod name.
    pub name: String,
    /// The pod phase.
    pub phase: Option<String>,
    /// The node name.
    pub node: Option<String>,
    /// Total restarts across containers.
    pub restarts: i32,
    /// Container states.
    #[serde(default)]
    pub containers: Vec<ContainerDiagnostic>,
}

/// A container's state.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ContainerDiagnostic {
    /// The container name.
    pub name: String,
    /// Whether the container is ready.
    pub ready: bool,
    /// The restart count.
    pub restart_count: i32,
    /// `running`, `waiting` or `terminated`.
    pub state: Option<String>,
    /// The state reason, for example `CrashLoopBackOff`.
    pub reason: Option<String>,
    /// The state message.
    pub message: Option<String>,
    /// The current terminated state's exit code.
    pub exit_code: Option<i32>,
    /// The previous terminated state's exit code.
    pub last_exit_code: Option<i32>,
}

/// A Kubernetes event.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EventDiagnostic {
    /// The namespace.
    pub namespace: Option<String>,
    /// The event name.
    pub name: String,
    /// The reason.
    pub reason: Option<String>,
    /// The message, redacted.
    pub message: Option<String>,
    /// The involved object kind.
    pub kind: Option<String>,
    /// The involved object name.
    pub object: Option<String>,
    /// The event count.
    pub count: Option<i32>,
    /// The last observation time.
    pub last_timestamp: Option<Timestamp>,
}

/// What the collector should gather for one app.
#[derive(Clone, Debug)]
pub struct AppRequest {
    /// The app name.
    pub app: AppName,
    /// The app namespace.
    pub namespace: NamespaceName,
    /// The phase that failed or completed.
    pub phase: String,
    /// The task result.
    pub result: RunResult,
    /// A human-readable message from the failure.
    pub message: Option<String>,
    /// Resources that failed to apply.
    pub resources: Vec<ResourceDiagnostic>,
}

impl AppRequest {
    /// Creates a request for an app.
    #[must_use]
    pub fn new(
        app: AppName,
        namespace: NamespaceName,
        phase: impl Into<String>,
        result: RunResult,
    ) -> Self {
        let phase: String = phase.into();
        Self {
            app,
            namespace,
            phase,
            result,
            message: None,
            resources: Vec::new(),
        }
    }

    /// Adds a human-readable failure message.
    #[must_use]
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        let message: String = message.into();
        self.message = Some(message);
        self
    }

    /// Adds resources that failed to apply.
    #[must_use]
    pub fn with_resources(mut self, resources: Vec<ResourceDiagnostic>) -> Self {
        self.resources = resources;
        self
    }
}

/// A diagnostics collection request.
#[derive(Clone, Debug)]
pub struct DiagnosticsRequest {
    /// The run ID.
    pub run_id: String,
    /// A one-line result summary.
    pub summary: String,
    /// The apps to collect.
    pub apps: Vec<AppRequest>,
}

impl DiagnosticsRequest {
    /// Creates a request for a run.
    #[must_use]
    pub fn new(run_id: impl Into<String>, summary: impl Into<String>) -> Self {
        let run_id: String = run_id.into();
        let summary: String = summary.into();
        Self {
            run_id,
            summary,
            apps: Vec::new(),
        }
    }

    /// Adds an app to collect.
    #[must_use]
    pub fn with_app(mut self, app: AppRequest) -> Self {
        self.apps.push(app);
        self
    }
}
