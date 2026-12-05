//! Command implementations.

pub(crate) mod cluster;
pub(crate) mod doctor;
pub(crate) mod manifest;
pub(crate) mod render;
pub(crate) mod run;
pub(crate) mod upgrade;

mod telemetry;

use std::path::PathBuf;

use miette::{IntoDiagnostic, Result};

use astrarium_selection::select;
use astrarium_suite::Manifest;
use astrarium_suite::plan::{SelectionRequest, append_step_summary, write_github_output};
use astrarium_suite::{AppName, Revision};

use crate::cli::{Cli, Command, ManifestCommand, PlanArgs};

/// Dispatches a parsed CLI command.
pub(crate) async fn dispatch(cli: Cli, manifest: Option<&Manifest>) -> Result<()> {
    match cli.command {
        Command::Version => {
            println!("astrarium {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Completions { shell } => {
            let mut command = <Cli as clap::CommandFactory>::command();
            clap_complete::generate(shell, &mut command, "astrarium", &mut std::io::stdout());
            Ok(())
        }
        Command::Doctor(args) => doctor::run(manifest, &args).await,
        Command::Manifest(args) => match args.command {
            ManifestCommand::Validate => manifest::validate(&cli.config),
            ManifestCommand::Schema => manifest::schema(),
        },
        Command::Plan(args) => plan(manifest, &args).await,
        Command::Run(args) => run::run(manifest, &args).await,
        Command::Upgrade(args) => upgrade::run(manifest, &args).await,
        Command::Render(args) => render::run(manifest, &args).await,
        Command::Cluster(args) => cluster::run(manifest, &args).await,
    }
}

async fn plan(manifest: Option<&Manifest>, args: &PlanArgs) -> Result<()> {
    let manifest = manifest.ok_or_else(|| miette::miette!("a manifest is required for `plan`"))?;

    let base = args
        .base
        .as_ref()
        .map(|value| Revision::new(value.clone()))
        .transpose()
        .into_diagnostic()?;
    let apps = args
        .apps
        .iter()
        .map(|name| AppName::new(name.clone()).into_diagnostic())
        .collect::<Result<Vec<_>>>()?;
    let request = SelectionRequest {
        base,
        head: None,
        previous_results: args.previous_results.clone(),
        apps,
        all: args.all,
    };
    let selected = select(manifest, &request).await.into_diagnostic()?;

    if args.json {
        let value = selected.to_json().into_diagnostic()?;
        println!(
            "{}",
            serde_json::to_string_pretty(&value).into_diagnostic()?
        );
    } else {
        print!("{}", selected.summary());
    }

    if let Some(path) = args
        .github_output
        .clone()
        .or_else(|| environment_path("GITHUB_OUTPUT"))
    {
        write_github_output(&selected, path).into_diagnostic()?;
    }
    if let Some(path) = args
        .step_summary
        .clone()
        .or_else(|| environment_path("GITHUB_STEP_SUMMARY"))
    {
        append_step_summary(&selected, path).into_diagnostic()?;
    }
    Ok(())
}

fn environment_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
