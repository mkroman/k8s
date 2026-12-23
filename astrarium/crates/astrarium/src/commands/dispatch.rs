//! CLI command dispatch and shared argument helpers.

use astrarium_suite::AppName;
use astrarium_suite::Manifest;
use clap::CommandFactory;
use miette::{IntoDiagnostic, Result};

use crate::cli::{Cli, Command, ManifestCommand};

use super::{changes, cluster, doctor, manifest, plan, render, run, upgrade};

/// Dispatches a parsed CLI command.
pub(crate) async fn dispatch(cli: Cli, manifest: Option<&Manifest>) -> Result<()> {
    match cli.command {
        Command::Version => {
            println!("astrarium {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Changes(args) => changes::run(&args).await,
        Command::Completions { shell } => {
            let mut command = <Cli as CommandFactory>::command();
            clap_complete::generate(shell, &mut command, "astrarium", &mut std::io::stdout());
            Ok(())
        }
        Command::Doctor(args) => doctor::run(manifest, &args).await,
        Command::Manifest(args) => match args.command {
            ManifestCommand::Validate { .. } => manifest::validate(&cli.config),
            ManifestCommand::Schema { .. } => manifest::schema(),
        },
        Command::Plan(args) => plan::run(manifest, &args).await,
        Command::Run(args) => run::run(manifest, &args).await,
        Command::Upgrade(args) => upgrade::run(manifest, &args).await,
        Command::Render(args) => render::run(manifest, &args).await,
        Command::Cluster(args) => cluster::run(manifest, &args).await,
    }
}

/// Returns the manifest or a diagnostic naming the command that requires it.
pub(crate) fn require_manifest<'a>(
    manifest: Option<&'a Manifest>,
    command: &str,
) -> Result<&'a Manifest> {
    manifest.ok_or_else(|| miette::miette!("a manifest is required for `{command}`"))
}

/// Parses the repeated `--app` values into validated app names.
pub(crate) fn app_names(names: &[String]) -> Result<Vec<AppName>> {
    names
        .iter()
        .map(|name| AppName::new(name.clone()).into_diagnostic())
        .collect()
}

#[cfg(test)]
mod tests {
    use astrarium_suite::AppName;

    #[test]
    fn require_manifest_names_the_command() {
        let error = super::require_manifest(None, "run").expect_err("manifest is missing");
        assert_eq!(error.to_string(), "a manifest is required for `run`");
    }

    #[test]
    fn app_names_validates_each_name() {
        let names = vec!["demo".to_owned(), "api".to_owned()];
        let parsed = super::app_names(&names).expect("valid names");
        assert_eq!(
            parsed,
            vec![
                AppName::new("demo").expect("demo"),
                AppName::new("api").expect("api")
            ]
        );

        let error = super::app_names(&["Not_Valid".to_owned()]).expect_err("invalid app name");
        assert!(error.to_string().contains("invalid app name"));
    }
}
