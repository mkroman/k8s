//! Astrarium command-line entry point.

mod cli;
mod commands;

use astrarium_observability::telemetry;
use astrarium_observability::telemetry::TelemetryOptions;
use astrarium_suite::Manifest;
use astrarium_suite::manifest::TelemetryConfig;
use clap::Parser;
use miette::{IntoDiagnostic, Result, miette};
use tracing::info;

use crate::cli::{Cli, ClusterCommand, Command, LogFormat, ManifestCommand};

#[tokio::main]
async fn main() -> Result<()> {
    let mut cli = Cli::parse();
    cli.config = cli.effective_config();

    let needs_manifest = match &cli.command {
        Command::Version
        | Command::Completions { .. }
        | Command::Doctor(_)
        | Command::Changes(_) => false,
        Command::Manifest(args) => !matches!(args.command, ManifestCommand::Schema { .. }),
        Command::Cluster(args) => matches!(args.command, ClusterCommand::Create { .. }),
        Command::Plan(_) | Command::Run(_) | Command::Upgrade(_) | Command::Render(_) => true,
    };

    let manifest = if matches!(&cli.command, Command::Changes(_)) {
        None
    } else if cli.config.exists() {
        Some(Manifest::load(&cli.config).into_diagnostic()?)
    } else if needs_manifest {
        return Err(miette!(
            "manifest {} does not exist; pass --config or create astrarium.toml",
            cli.config.display()
        ));
    } else {
        None
    };

    let telemetry_config = if cli.no_telemetry {
        TelemetryConfig {
            enabled: false,
            ..TelemetryConfig::default()
        }
    } else {
        manifest.as_ref().map_or_else(
            || TelemetryConfig {
                enabled: false,
                ..TelemetryConfig::default()
            },
            |manifest| manifest.telemetry.clone(),
        )
    };

    let runtime = RuntimeMetadata::detect();
    let options = TelemetryOptions {
        json: cli.log_format == LogFormat::Json,
        run_id: telemetry::new_run_id(),
        repository: runtime.repository,
        revision: runtime.revision,
        trace_file: cli.trace_file.clone(),
    };
    let guard = telemetry::init(&telemetry_config, &options).into_diagnostic()?;
    info!(
        version = env!("CARGO_PKG_VERSION"),
        config = %cli.config.display(),
        "starting astrarium"
    );

    let result = commands::dispatch(cli, manifest.as_ref()).await;
    if let Err(error) = guard.shutdown() {
        tracing::warn!(%error, "telemetry shutdown failed; continuing");
    }
    result
}

#[derive(Debug, Default)]
struct RuntimeMetadata {
    repository: Option<String>,
    revision: Option<String>,
}

impl RuntimeMetadata {
    fn detect() -> Self {
        // Git metadata is intentionally best effort. The manifest remains the
        // source of truth and a run outside a repository is valid.
        Self {
            repository: std::env::var("GITHUB_SERVER_URL")
                .ok()
                .zip(std::env::var("GITHUB_REPOSITORY").ok())
                .map(|(server, repository)| format!("{server}/{repository}")),
            revision: std::env::var("GITHUB_SHA").ok(),
        }
    }
}
