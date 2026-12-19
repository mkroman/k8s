//! Typed repository discovery for live dependency managers and declarations.
//!
//! [`discover`] walks a repository deterministically, runs every enabled
//! manager and catalog declaration, and aggregates observations into typed
//! [`DiscoveredDependency`] values. Discovery never edits files.
//!
//! Manager IDs are the first dotted segment of an adapter ID: `helm` owns the
//! `helm.chart.app-version`, `helm.chart.artifacthub-image`, and
//! `helm.values.*` adapters; `github-actions` owns
//! `github-actions.workflow.image-env`. Dependency IDs for declarations use
//! their explicit `dependency` name or a lowercase slug of the GitHub
//! repository; auto-discovered images use a lowercase slug of their canonical
//! OCI repository such as `ghcr-io-owner-app`. Occurrences with the same
//! canonical source identity aggregate, while two different identities that
//! derive the same ID fail with [`DiscoveryError::DependencyIdCollision`].
//!
//! The root re-exports discovery types and [`discover`]. Model types live in
//! `model`, errors in `error`, repository walking and reads in `scan`,
//! aggregation in `collector`, locator labels in `locator`, managers in
//! `declarations`, `helm`, and `workflow`, and shared helpers in `tree` and
//! `observed`.

mod collector;
mod declarations;
mod error;
mod helm;
mod locator;
mod model;
mod observed;
mod scan;
mod tree;
mod workflow;

pub use error::DiscoveryError;
pub use model::{
    DependencySourceSpec, DiscoveredDeclaration, DiscoveredDependency, DiscoveredOccurrence,
    Discovery,
};
pub use scan::discover;
