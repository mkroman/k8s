//! Command-line interface definitions.

use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::check::{CheckOptions, Stage, StageFilters};
use crate::schema::SchemaAction;

/// Offline validation for the home-lab Kubernetes `GitOps` repository.
#[derive(Debug, Parser)]
#[command(
    name = "repo-check",
    version,
    about,
    long_about = None,
    propagate_version = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// The repository root directory.
    #[arg(long, global = true, default_value = ".", value_name = "DIR")]
    pub root: PathBuf,
    /// The command to run.
    #[command(subcommand)]
    pub command: Command,
}

/// Top-level commands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run offline repository validation stages.
    Check(CheckArgs),
    /// Work with generated repository schemas.
    Schema(SchemaArgs),
}

/// Stage selector accepted by `--only`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum OnlyStage {
    /// YAML syntax validation with `yamllint`.
    Yaml,
    /// Kustomize builds and catalogue profile rendering.
    Kustomize,
    /// Helm chart and catalogue profile rendering.
    Helm,
    /// Typed cross-resource policies over rendered outputs.
    Policies,
    /// Every implemented stage.
    All,
}

/// Arguments for `repo-check check`.
#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Run only the selected stages (comma-separated or repeated).
    #[arg(
        long,
        value_enum,
        value_delimiter = ',',
        action = clap::ArgAction::Append,
        value_name = "STAGE"
    )]
    pub only: Vec<OnlyStage>,
    /// Restrict Helm charts/catalogue sources, Kustomize builds and policies to paths under PATH; unmatched or invalid paths fail when render stages or policies run (does not apply to yaml).
    #[arg(long = "path", value_name = "PATH", action = clap::ArgAction::Append)]
    pub paths: Vec<PathBuf>,
    /// Restrict catalogue application profiles and policies to NAME.
    #[arg(long = "app", value_name = "NAME", action = clap::ArgAction::Append)]
    pub apps: Vec<String>,
}

impl CheckArgs {
    /// Converts the parsed arguments into check options for `root`.
    #[must_use]
    pub fn into_options(&self, root: &Path) -> CheckOptions {
        CheckOptions {
            root: root.to_path_buf(),
            stages: selected_stages(&self.only),
            filters: StageFilters {
                paths: self.paths.clone(),
                apps: self.apps.clone(),
            },
        }
    }
}

/// Returns the selected stages in deterministic execution order.
#[must_use]
pub fn selected_stages(only: &[OnlyStage]) -> Vec<Stage> {
    if only.is_empty() || only.contains(&OnlyStage::All) {
        return Stage::ALL.to_vec();
    }
    Stage::ALL
        .into_iter()
        .filter(|stage| {
            only.iter().any(|selected| match (stage, selected) {
                (Stage::Yaml, OnlyStage::Yaml)
                | (Stage::Kustomize, OnlyStage::Kustomize)
                | (Stage::Helm, OnlyStage::Helm)
                | (Stage::Policies, OnlyStage::Policies) => true,
                (
                    _,
                    OnlyStage::All
                    | OnlyStage::Yaml
                    | OnlyStage::Kustomize
                    | OnlyStage::Helm
                    | OnlyStage::Policies,
                ) => false,
            })
        })
        .collect()
}

/// Arguments for `repo-check schema`.
#[derive(Debug, Args)]
pub struct SchemaArgs {
    /// The schema subcommand.
    #[command(subcommand)]
    pub command: SchemaCommand,
}

/// Schema subcommands.
#[derive(Debug, Subcommand)]
pub enum SchemaCommand {
    /// Print, write or check apps/values.schema.json.
    AppsValues(SchemaModeArgs),
    /// Print, write or check e2e/schema.json for chart-local e2e metadata.
    E2e(SchemaModeArgs),
}

/// Flags shared by `repo-check schema` subcommands.
#[derive(Debug, Args)]
pub struct SchemaModeArgs {
    /// Fail when the committed schema is stale.
    #[arg(long, conflicts_with = "write")]
    pub check: bool,
    /// Regenerate the committed schema.
    #[arg(long, conflicts_with = "check")]
    pub write: bool,
}

impl SchemaModeArgs {
    /// Returns the requested schema action.
    #[must_use]
    pub const fn action(&self) -> SchemaAction {
        if self.check {
            SchemaAction::Check
        } else if self.write {
            SchemaAction::Write
        } else {
            SchemaAction::Print
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory as _, Parser as _};

    use super::{Cli, Command, OnlyStage, SchemaCommand, selected_stages};
    use crate::check::Stage;
    use crate::schema::SchemaAction;

    #[test]
    fn defaults_to_all_stages() {
        let cli = Cli::try_parse_from(["repo-check", "check"]).expect("valid CLI");
        assert_eq!(cli.root, std::path::PathBuf::from("."));
        let Command::Check(args) = cli.command else {
            panic!("expected check command");
        };
        assert_eq!(selected_stages(&args.only), Stage::ALL.to_vec());
        let options = args.into_options(&cli.root);
        assert_eq!(
            options.stages,
            vec![Stage::Yaml, Stage::Kustomize, Stage::Helm, Stage::Policies]
        );
    }

    #[test]
    fn parses_comma_separated_and_repeated_stage_filters() {
        let cli = Cli::try_parse_from([
            "repo-check",
            "--root",
            "/repo",
            "check",
            "--only",
            "helm,yaml",
            "--only",
            "helm",
            "--path",
            "monitoring",
            "--path",
            "grafana",
            "--app",
            "stalwart",
        ])
        .expect("valid CLI");
        assert_eq!(cli.root, std::path::PathBuf::from("/repo"));
        let Command::Check(args) = cli.command else {
            panic!("expected check command");
        };
        assert_eq!(selected_stages(&args.only), vec![Stage::Yaml, Stage::Helm]);
        let options = args.into_options(&cli.root);
        assert_eq!(options.filters.paths.len(), 2);
        assert_eq!(options.filters.apps, vec!["stalwart".to_owned()]);
        assert_eq!(
            selected_stages(&[OnlyStage::All, OnlyStage::Helm]),
            Stage::ALL.to_vec()
        );
        assert_eq!(
            selected_stages(&[OnlyStage::Policies]),
            vec![Stage::Policies]
        );
    }

    #[test]
    fn help_documents_path_filter_scope() {
        let mut command = Cli::command();
        let help = command
            .find_subcommand_mut("check")
            .expect("check subcommand")
            .render_long_help()
            .to_string();
        let compact = help.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(compact.contains("does not apply to yaml"), "{help}");
        assert!(compact.contains("--path <PATH>"), "{help}");
    }

    #[test]
    fn parses_schema_modes() {
        let print =
            Cli::try_parse_from(["repo-check", "schema", "apps-values"]).expect("schema print");
        let Command::Schema(args) = print.command else {
            panic!("expected schema command");
        };
        let SchemaCommand::AppsValues(values) = args.command else {
            panic!("expected apps-values schema");
        };
        assert_eq!(values.action(), SchemaAction::Print);

        let write = Cli::try_parse_from(["repo-check", "schema", "apps-values", "--write"])
            .expect("schema write");
        let Command::Schema(args) = write.command else {
            panic!("expected schema command");
        };
        let SchemaCommand::AppsValues(values) = args.command else {
            panic!("expected apps-values schema");
        };
        assert_eq!(values.action(), SchemaAction::Write);

        let check = Cli::try_parse_from(["repo-check", "schema", "apps-values", "--check"])
            .expect("schema check");
        let Command::Schema(args) = check.command else {
            panic!("expected schema command");
        };
        let SchemaCommand::AppsValues(values) = args.command else {
            panic!("expected apps-values schema");
        };
        assert_eq!(values.action(), SchemaAction::Check);

        let e2e = Cli::try_parse_from(["repo-check", "schema", "e2e", "--check"])
            .expect("e2e schema check");
        let Command::Schema(args) = e2e.command else {
            panic!("expected schema command");
        };
        let SchemaCommand::E2e(values) = args.command else {
            panic!("expected e2e schema");
        };
        assert_eq!(values.action(), SchemaAction::Check);

        assert!(
            Cli::try_parse_from(["repo-check", "schema", "apps-values", "--check", "--write",])
                .is_err()
        );
        assert!(
            Cli::try_parse_from(["repo-check", "schema", "e2e", "--check", "--write"]).is_err()
        );
    }
}
