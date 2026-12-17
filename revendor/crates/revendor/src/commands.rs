//! Command dispatch.

use miette::Result;

use crate::cli::{Cli, Command};
use crate::context::Context;

mod adopt;
mod apply;
mod changeset;
mod check;
mod discover;
mod explain;
mod live;
mod outdated;
mod plan;
mod publish;
mod summary;
mod update;
mod validate;
mod verify;

use plan::PlanRequest;

/// Runs the requested command and returns its exit code.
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
