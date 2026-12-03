//! Command dispatch.

use crate::cli::{Cli, Command};
use crate::context::Context;

mod adopt;
mod apply;
mod changeset;
mod check;
mod outdated;
mod plan;
mod publish;
mod summary;
mod update;
mod validate;
mod verify;

/// Runs the requested command and returns its exit code.
pub(crate) async fn run(cli: Cli) -> miette::Result<i32> {
    let context = Context::load(&cli)?;
    match cli.command {
        Command::Check => check::run(&context),
        Command::Outdated {
            component,
            allow_major,
        } => outdated::run(&context, component.as_deref(), allow_major, cli.json).await,
        Command::Plan {
            component,
            to,
            latest,
            allow_major,
            allow_crd_removal,
            ignore_in_flight,
            refresh,
            changeset,
        } => {
            let request = plan::PlanRequest {
                component: &component,
                to: to.as_deref(),
                latest,
                policy: plan::PlanPolicy {
                    allow_major,
                    allow_crd_removal,
                },
                ignore_in_flight,
                refresh,
            };
            plan::run(&context, &request, changeset.as_deref(), cli.json).await
        }
        Command::Apply { changeset } => apply::run(&context, &changeset),
        Command::Update {
            component,
            to,
            latest,
            allow_major,
            allow_crd_removal,
            ignore_in_flight,
            refresh,
            no_validate,
        } => {
            let request = plan::PlanRequest {
                component: &component,
                to: to.as_deref(),
                latest,
                policy: plan::PlanPolicy {
                    allow_major,
                    allow_crd_removal,
                },
                ignore_in_flight,
                refresh,
            };
            update::run(&context, &request, no_validate).await
        }
        Command::Adopt { component, to } => adopt::run(&context, &component, &to).await,
        Command::Verify { component } => verify::run(&context, component.as_deref()).await,
        Command::Publish { changeset, dry_run } => {
            publish::run(&context, &changeset, dry_run).await
        }
    }
}
