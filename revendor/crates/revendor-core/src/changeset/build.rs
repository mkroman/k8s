//! Building a change set from repository state and an upstream artifact.
//!
//! The root re-exports the public input types and build entry point; each leaf
//! owns one concern:
//!
//! - `run` owns the build sequence.
//! - `repository` checks the artifact and catalog against the worktree, and
//!   stages the file writes and deletes.
//! - `output` builds the lock, applies the CRD-removal guard, assembles the
//!   change set and renders its pull request body.
//! - `tests` covers builds against temporary repositories.

pub(super) mod output;
mod repository;
mod run;

#[cfg(test)]
mod tests;

pub use output::BuildOptions;
pub use repository::Upstream;
pub use run::{UpdateSpec, build, build_unit};
