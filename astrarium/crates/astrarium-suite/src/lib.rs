//! Suite manifest, semantic types and change selection for Astrarium.
//!
//! This crate owns the pure suite model: the native `astrarium.toml` manifest,
//! the semantic value types and the plan that selects apps from an explicit
//! request or a Git change set. It has no dependency on the Kubernetes,
//! Docker or telemetry stacks, so the model can be tested and versioned on its
//! own. Runtime orchestration lives in `astrarium-core`, which re-exports these
//! modules.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod manifest;
pub mod plan;
pub mod types;

pub use manifest::{AppSpec, Manifest, ManifestError, NamespaceSpec, ProjectSpec, RendererKind};
pub use plan::{
    Plan, PlannedApp, PreviousResults, PreviousRunStatus, SelectionReason, SelectionRequest,
};
pub use types::{
    AppName, ChartVersion, ContentHash, HumanDuration, NamespaceName, ProjectName, Revision,
    ValueError,
};
