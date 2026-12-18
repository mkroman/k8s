//! Verified state for one live dependency.
//!
//! Unlike a vendored component lock, a dependency lock records every artifact
//! resolved for the dependency, every occurrence edited in repository files,
//! and the local proofs that validated the update. The lock is schema-versioned
//! independently from the component [`Lock`](crate::Lock).
//!
//! The root re-exports the public data model and error type; each leaf owns one
//! concern:
//!
//! - `model` owns the schema, loading, canonical serialisation and validation.
//! - `error` holds the dependency-lock validation error.
//! - `tests` covers schema validation and TOML round trips.

mod error;
mod model;
#[cfg(test)]
mod tests;

pub use error::DependencyLockError;
pub use model::{
    DEPENDENCY_LOCK_FORMAT, DependencyArtifactLock, DependencyLock, DependencyOccurrenceLock,
    DependencyProofLock, OccurrenceLocator, OccurrenceValue, PinPolicy, Representation,
    WorkflowEnvLayout, WorkflowScope,
};
