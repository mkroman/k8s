//! Building a change set from repository state and an upstream artifact.
//!
//! The root re-exports the public input types and owns the build sequence; each
//! leaf owns one concern:
//!
//! - `repository` checks the artifact and catalog against the worktree, and
//!   stages the file writes and deletes.
//! - `output` builds the lock, applies the CRD-removal guard, assembles the
//!   change set and renders its pull request body.
//! - `tests` covers builds against temporary repositories.

mod output;
mod repository;

#[cfg(test)]
mod tests;

pub use output::BuildOptions;
pub use repository::Upstream;

use std::path::Path;

use super::model::ChangeSet;
use crate::catalog::Component;
use crate::error::Result;
use crate::lock::Lock;

/// Builds a change set from the current repository state and an upstream artifact.
///
/// # Errors
///
/// Returns an error when the downloaded bytes do not match the recorded digest,
/// when a catalog assertion or edit does not match the repository, when the
/// release removes CRDs without `allow_crd_removal`, or when a file cannot be
/// read.
pub fn build(
    root: &Path,
    component: &Component,
    previous: Option<&Lock>,
    upstream: &Upstream<'_>,
    options: &BuildOptions<'_>,
) -> Result<ChangeSet> {
    let staged = repository::stage(root, component, previous, upstream)?;
    output::assemble(component, previous, upstream, options, staged)
}
