//! Core runtime library for Astrarium, a test orchestrator for Kubernetes
//! GitOps.
//!
//! The workspace separates the pure suite model, the external toolchain and
//! runtime orchestration. The `astrarium-suite` crate owns the native suite
//! manifest, the semantic value types and change selection, so it can be
//! tested and versioned without the Kubernetes, Docker and telemetry stacks.
//! The `astrarium-toolchain` crate owns external command execution, credential
//! redaction, Helm and Kustomize rendering and the local chart repository.
//! This crate owns the Kubernetes and Argo CD clients, cluster lifecycle,
//! probes, diagnostics, telemetry and the run and upgrade orchestration. The
//! suite model and the toolchain are re-exported here so existing internal and
//! external paths keep working.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod argocd;
pub mod clock;
pub mod cluster;
pub mod diagnostics;
pub mod kube;

mod poll;

pub mod probe;
pub mod run;
pub mod telemetry;
pub mod upgrade;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use argocd::{AppProject, AppProjectSpec, Application, ApplicationSpec};
pub use astrarium_suite::{
    AppName, AppSpec, ChartVersion, ContentHash, HumanDuration, Manifest, ManifestError,
    NamespaceName, NamespaceSpec, Plan, PlannedApp, PreviousResults, PreviousRunStatus,
    ProjectName, ProjectSpec, RendererKind, Revision, SelectionReason, SelectionRequest,
    ValueError,
};
pub use astrarium_suite::{manifest, plan, types};
pub use astrarium_toolchain::BoxFuture;
pub use astrarium_toolchain::command::{
    CommandError, CommandOutput, CommandRunner, CommandSpec, RealCommandRunner, Tool,
};
pub use astrarium_toolchain::render::{ChartRenderer, RenderError, RenderRequest, RenderedApp};
pub use astrarium_toolchain::{command, render};
pub use clock::{Clock, SystemClock};
pub use cluster::{ClusterError, ClusterHandle, ClusterOptions, ClusterProvider};
pub use upgrade::{UpgradeError, UpgradeOptions, UpgradeReport};
