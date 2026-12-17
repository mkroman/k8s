//! The `update` command.

use miette::Result;
use revendor_core::changeset;

use super::plan;
use super::plan::PlanRequest;
use super::summary;
use super::validate;
use crate::context::Context;

/// Plans and applies an update, then runs the catalog's validation tasks.
pub(super) async fn run(
    context: &Context,
    request: &PlanRequest<'_>,
    no_validate: bool,
) -> Result<i32> {
    use miette::IntoDiagnostic as _;

    let Some(built) = plan::plan(context, request).await? else {
        return Ok(2);
    };
    changeset::apply(&context.root, &built).into_diagnostic()?;
    if !no_validate {
        let mut tasks = Vec::new();
        for update in &built.updates {
            let definition = context.component(&update.component)?;
            for task in &definition.validate {
                if !tasks.contains(task) {
                    tasks.push(task.clone());
                }
            }
        }
        validate::validate_tasks(&tasks)?;
    }
    summary::print_summary(&built);
    Ok(0)
}
