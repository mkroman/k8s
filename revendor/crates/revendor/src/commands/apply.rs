//! The `apply` command.

use miette::IntoDiagnostic as _;
use revendor_core::changeset;

use super::changeset::read_changeset;
use crate::context::Context;

/// Applies a change set to the worktree.
pub(super) fn run(context: &Context, path: &str) -> miette::Result<i32> {
    let plan = read_changeset(path)?;
    changeset::apply(&context.root, &plan).into_diagnostic()?;
    println!(
        "applied {} change(s) for {}",
        plan.files.len(),
        plan.component
    );
    Ok(0)
}
