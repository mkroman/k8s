//! Command dispatch.

use miette::Result;

use super::adopt;
use super::apply;
use super::check;
use super::discover;
use super::explain;
use super::outdated;
use super::plan::{self, PlanRequest};
use super::publish;
use super::update;
use super::verify;
use crate::cli::{Cli, Command};
use crate::context::Context;

/// Runs the requested command and returns its exit code.
///
/// # Errors
///
/// Returns an error when loading the context or running the selected command fails.
pub(crate) async fn run(cli: Cli) -> Result<i32> {
    let context = Context::load(&cli)?;
    match cli.command {
        Command::Check => check::run(&context),
        Command::Discover => discover::run(&context, cli.json),
        Command::Explain { target } => explain::run(&context, &target, cli.json),
        Command::Outdated {
            component,
            allow_major,
        } => outdated::run(&context, component.as_deref(), allow_major, cli.json).await,
        Command::Plan { plan, changeset } => {
            let request = PlanRequest::from_args(&plan);
            plan::run(&context, &request, changeset.as_deref(), cli.json).await
        }
        Command::Apply { changeset } => apply::run(&context, &changeset),
        Command::Update { plan, no_validate } => {
            let request = PlanRequest::from_args(&plan);
            update::run(&context, &request, no_validate).await
        }
        Command::Adopt { component, to } => adopt::run(&context, &component, &to).await,
        Command::Verify { component } => verify::run(&context, component.as_deref()).await,
        Command::Publish { changeset, dry_run } => {
            publish::run(&context, &changeset, dry_run).await
        }
    }
}
