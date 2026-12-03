//! The `update` command.

use miette::IntoDiagnostic as _;
use revendor_core::changeset;

use super::plan::{PlanRequest, plan};
use super::summary::print_summary;
use super::validate::validate;
use crate::context::Context;

/// Plans and applies an update, then runs the catalog's validation tasks.
pub(super) async fn run(
    context: &Context,
    request: &PlanRequest<'_>,
    no_validate: bool,
) -> miette::Result<i32> {
    let name = request.component.to_owned();
    let Some(plan) = plan(context, request).await? else {
        return Ok(2);
    };
    changeset::apply(&context.root, &plan).into_diagnostic()?;
    let definition = context.component(&name)?;
    if !no_validate {
        validate(definition)?;
    }
    print_summary(&plan);
    Ok(0)
}
