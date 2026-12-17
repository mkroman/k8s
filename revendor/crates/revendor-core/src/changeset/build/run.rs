//! The change-set build sequence.

use std::path::Path;

use super::output::{self, Member};
use super::repository::{self, Overlay};
use crate::catalog::Component;
use crate::changeset::ChangeSetError;
use crate::changeset::model::{ChangeSet, FileChange, Unit};
use crate::error::Result;
use crate::lock::Lock;

use super::output::BuildOptions;
use super::repository::Upstream;

/// One component update to include in a change set.
#[derive(Debug)]
pub struct UpdateSpec<'catalog> {
    /// Component being updated.
    pub component: &'catalog Component,
    /// Previously recorded lock, when there is one.
    pub previous: Option<&'catalog Lock>,
    /// Upstream release selected for the update.
    pub upstream: Upstream<'catalog>,
}

/// Builds a single-component change set from the current repository state and
/// an upstream artifact.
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
    let specs = [UpdateSpec {
        component,
        previous,
        upstream: upstream.clone(),
    }];
    build_unit(root, Unit::component(&component.name), &specs, options)
}

/// Builds one change set from several component updates against the same base.
///
/// Updates are staged in order into a shared in-memory overlay. Each member
/// sees earlier members' writes, and the returned change set contains one final
/// file operation per path.
///
/// # Errors
///
/// Returns an error when no updates are supplied, when any update fails its
/// digest, assertion, edit, CRD-removal or reference checks, or when the
/// repository cannot be read.
pub fn build_unit(
    root: &Path,
    unit: Unit,
    specs: &[UpdateSpec<'_>],
    options: &BuildOptions<'_>,
) -> Result<ChangeSet> {
    if specs.is_empty() {
        return Err(ChangeSetError::Empty.into());
    }
    let mut overlay = Overlay::new(root);
    let mut prepared = Vec::with_capacity(specs.len());
    for spec in specs {
        let staged = repository::stage(&overlay, spec.component, spec.previous, &spec.upstream)?;
        prepared.push(output::prepare(
            spec.component,
            spec.previous,
            &spec.upstream,
            options,
            &staged,
            &mut overlay,
        )?);
    }
    let files: Vec<FileChange> = overlay.changes()?;
    let members: Vec<Member<'_>> = specs
        .iter()
        .zip(&prepared)
        .map(|(spec, prepared)| Member {
            component: spec.component,
            prepared,
        })
        .collect();
    Ok(output::assemble(unit, &members, options, files))
}
