//! The `apply` command.

use miette::Result;
use revendor_core::changeset as core_changeset;

use super::changeset;
use crate::context::Context;

/// Applies a change set to the worktree.
pub(super) fn run(context: &Context, path: &str) -> Result<i32> {
    use miette::IntoDiagnostic as _;

    let plan = changeset::read_changeset(path)?;
    core_changeset::apply(&context.root, &plan).into_diagnostic()?;
    println!(
        "applied {} change(s) for {}",
        plan.files.len(),
        plan.component
    );
    Ok(0)
}
