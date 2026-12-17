//! The `publish` command.

use miette::Result;

use super::changeset;
use crate::context::Context;

/// Publishes a change set as a branch and pull request.
pub(super) async fn run(context: &Context, changeset: &str, dry_run: bool) -> Result<i32> {
    use miette::IntoDiagnostic as _;

    let plan = changeset::read_changeset(changeset)?;
    let branch = format!("vendor/{}", plan.component);
    let target = context
        .catalog
        .settings
        .publish_repository
        .as_deref()
        .ok_or_else(|| miette::miette!("catalog settings.publish_repository is not set"))?;
    if dry_run {
        println!(
            "would publish {} to {branch} on {target}: {}",
            plan.component, plan.pr_title
        );
        return Ok(0);
    }
    if context.token.is_none() {
        return Err(miette::miette!("no GitHub token found; set REVENDOR_TOKEN"));
    }
    let outcome = context
        .client
        .publish(target, &context.catalog.settings.default_branch, &plan)
        .await
        .into_diagnostic()?;
    println!(
        "{} #{}: {}",
        if outcome.created { "opened" } else { "updated" },
        outcome.pr_number,
        outcome.pr_url
    );
    Ok(0)
}
