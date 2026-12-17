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

    let name = request.component.to_owned();
    let Some(built) = plan::plan(context, request).await? else {
        return Ok(2);
    };
    changeset::apply(&context.root, &built).into_diagnostic()?;
    let definition = context.component(&name)?;
    if !no_validate {
        validate::validate(definition)?;
    }
    summary::print_summary(&built);
    Ok(0)
}
