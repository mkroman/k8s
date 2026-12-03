//! The `publish` command.

use miette::IntoDiagnostic as _;
use revendor_github::Client;

use super::changeset::read_changeset;
use crate::context::Context;

/// Publishes a change set as a branch and pull request.
pub(super) async fn run(context: &Context, changeset: &str, dry_run: bool) -> miette::Result<i32> {
    let plan = read_changeset(changeset)?;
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
    let token = context
        .token
        .clone()
        .ok_or_else(|| miette::miette!("no GitHub token found; set REVENDOR_TOKEN"))?;
    let client = Client::new(Some(token)).into_diagnostic()?;
    let outcome = client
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
