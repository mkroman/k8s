//! The change-set build sequence.

use std::path::Path;

use super::output;
use super::repository;
use crate::catalog::Component;
use crate::changeset::model::ChangeSet;
use crate::error::Result;
use crate::lock::Lock;

use super::output::BuildOptions;
use super::repository::Upstream;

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
