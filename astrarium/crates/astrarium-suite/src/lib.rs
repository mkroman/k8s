//! Suite manifest, semantic types and plan model for Astrarium.
//!
//! This crate owns the pure suite model: the native `astrarium.toml` manifest,
//! the semantic value types, the plan model that selects apps from an explicit
//! request or the whole suite, the shared time primitives ([`Clock`], [`Poll`]
//! and [`BoxFuture`]) that the runtime crates build their bounded waits on,
//! and Kubernetes document splitting. It has no dependency on `gix`, the
//! Kubernetes, Docker or telemetry stacks, so the model can be tested and
//! versioned on its own. Git-backed change selection lives in
//! `astrarium-selection`; runtime orchestration lives in `astrarium-runtime`.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod clock;
pub mod documents;
pub mod manifest;
pub mod plan;
pub mod poll;
pub mod types;

pub use clock::{Clock, SystemClock};
pub use documents::{DocumentError, manifest_count, split_kubernetes_documents};
pub use manifest::{AppSpec, Manifest, ManifestError, NamespaceSpec, ProjectSpec, RendererKind};
pub use plan::{
    Plan, PlanError, PlannedApp, PreviousResults, PreviousRunStatus, SelectionReason,
    SelectionRequest,
};
pub use poll::Poll;
pub use types::{
    AppName, ChartVersion, ClusterName, ContentHash, HumanDuration, NamespaceName, ProjectName,
    Revision, ValueError,
};

/// A boxed, sendable future used by object-safe async traits.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
