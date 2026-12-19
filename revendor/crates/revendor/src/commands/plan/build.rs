//! Change-set staging shared by `plan` and `adopt`.

use miette::Result;
use revendor_core::catalog::Component;
use revendor_core::changeset::{self, BuildOptions, ChangeSet, Unit, UpdateSpec};
use revendor_core::lock::Lock;

use super::fetch::Fetched;
use super::notes::CollectedReleaseNotes;
use crate::context::Context;

/// Builds a change set for `component` from a fetched artifact and its release notes.
///
/// # Errors
///
/// Returns an error when the upstream digest, catalog assertions, edits or
/// references do not match, when the release removes CRDs and
/// `allow_crd_removal` is false, or when a repository file cannot be read.
pub(in crate::commands) fn build_changeset(
    context: &Context,
    component: &Component,
    previous: Option<&Lock>,
    fetched: &Fetched,
    notes: &CollectedReleaseNotes,
    base: &str,
    allow_crd_removal: bool,
) -> Result<ChangeSet> {
    use miette::IntoDiagnostic as _;

    let upstream = fetched.upstream(notes);
    let options = BuildOptions {
        tool_version: env!("CARGO_PKG_VERSION"),
        lock_dir: &context.catalog.settings.lock_dir,
        base,
        allow_crd_removal,
    };
    changeset::build(&context.root, component, previous, &upstream, &options).into_diagnostic()
}

/// Builds one change set for a component or group from fetched updates.
///
/// # Errors
///
/// Returns an error when any upstream digest, catalog assertion, edit or
/// reference does not match, when a release removes CRDs and
/// `allow_crd_removal` is false, or when a repository file cannot be read.
pub(in crate::commands) fn build_unit_changeset(
    context: &Context,
    unit: Unit,
    specs: &[UpdateSpec<'_>],
    base: &str,
    allow_crd_removal: bool,
) -> Result<ChangeSet> {
    use miette::IntoDiagnostic as _;

    let options = BuildOptions {
        tool_version: env!("CARGO_PKG_VERSION"),
        lock_dir: &context.catalog.settings.lock_dir,
        base,
        allow_crd_removal,
    };
    changeset::build_unit(&context.root, unit, specs, &options).into_diagnostic()
}
