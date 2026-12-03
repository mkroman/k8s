//! Command-line interface for `revendor`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod cli;
mod commands;
mod context;

use clap::Parser as _;

#[tokio::main]
async fn main() -> miette::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_target(false)
        .init();
    let code = commands::run(cli::Cli::parse()).await?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}
