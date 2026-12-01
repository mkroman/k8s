//! Core runtime library for Astrarium, a test orchestrator for Kubernetes
//! GitOps.
//!
//! The workspace separates the pure suite model, the external toolchain, the
//! cluster layer and runtime orchestration. The `astrarium-suite` crate owns
//! the native suite manifest, the semantic value types, change selection and
//! the shared time primitives, so it can be tested and versioned without the
//! Kubernetes, Docker and telemetry stacks. The `astrarium-toolchain` crate
//! owns external command execution, credential redaction, Helm and Kustomize
//! rendering and the local chart repository. The `astrarium-kube` crate owns
//! the Kubernetes API boundary, probes, Argo CD resources and installation,
//! and the kind cluster lifecycle. This crate owns diagnostics, telemetry and
//! the run and upgrade orchestration. The lower layers are re-exported here so
//! existing internal and external paths keep working.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod diagnostics;
pub mod run;
pub mod telemetry;
pub mod upgrade;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use astrarium_kube::argocd::{AppProject, AppProjectSpec, Application, ApplicationSpec};
pub use astrarium_kube::cluster::{ClusterError, ClusterHandle, ClusterOptions, ClusterProvider};
pub use astrarium_kube::{argocd, cluster, kube, probe};
pub use astrarium_suite::BoxFuture;
pub use astrarium_suite::clock::{Clock, SystemClock};
pub use astrarium_suite::{
    AppName, AppSpec, ChartVersion, ContentHash, HumanDuration, Manifest, ManifestError,
    NamespaceName, NamespaceSpec, Plan, PlannedApp, PreviousResults, PreviousRunStatus,
    ProjectName, ProjectSpec, RendererKind, Revision, SelectionReason, SelectionRequest,
    ValueError,
};
pub use astrarium_suite::{clock, manifest, plan, poll, types};
pub use astrarium_toolchain::command::{
    CommandError, CommandOutput, CommandRunner, CommandSpec, RealCommandRunner, Tool,
};
pub use astrarium_toolchain::render::{ChartRenderer, RenderError, RenderRequest, RenderedApp};
pub use astrarium_toolchain::{command, render};
pub use upgrade::{UpgradeError, UpgradeOptions, UpgradeReport};
