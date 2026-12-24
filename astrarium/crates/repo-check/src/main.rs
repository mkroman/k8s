//! `repo-check` command-line entry point.

use std::sync::Arc;

use clap::Parser as _;
use miette::{IntoDiagnostic as _, Result};

use astrarium_toolchain::command::RealCommandRunner;

use repo_check::check;
use repo_check::cli::{Cli, Command, SchemaCommand};
use repo_check::schema;
use repo_check::tools::WhichToolProbe;

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let exit_code = match cli.command {
        Command::Check(args) => {
            let options = args.into_options(&cli.root);
            let runner = Arc::new(RealCommandRunner);
            let outcome = check::run(&options, runner, &WhichToolProbe).await;
            print!("{}", outcome.render());
            outcome.exit_code()
        }
        Command::Schema(args) => {
            let SchemaCommand::AppsValues(values) = args.command;
            let result = schema::run(&cli.root, values.action()).into_diagnostic()?;
            print!("{}", result.stdout);
            eprint!("{}", result.stderr);
            result.exit_code
        }
    };
    if exit_code != 0 {
        std::process::exit(i32::from(exit_code));
    }
    Ok(())
}
