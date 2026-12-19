//! Command-line interface definitions.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;

/// Clockwork test orchestration for Kubernetes `GitOps`.
#[derive(Debug, Parser)]
#[command(
    name = "astrarium",
    version,
    about,
    long_about = None,
    propagate_version = true,
    arg_required_else_help = true
)]
pub(crate) struct Cli {
    /// The suite manifest.
    #[arg(
        long,
        env = "ASTRARIUM_CONFIG",
        default_value = "astrarium.toml",
        value_name = "PATH"
    )]
    pub config: PathBuf,

    /// Log output format.
    #[arg(
        long,
        global = true,
        env = "ASTRARIUM_LOG_FORMAT",
        value_enum,
        default_value_t = LogFormat::Text
    )]
    pub log_format: LogFormat,

    /// Disable OpenTelemetry even when the manifest enables it.
    #[arg(long, global = true, env = "ASTRARIUM_NO_TELEMETRY")]
    pub no_telemetry: bool,

    /// Write the run's spans to an OTLP JSON file that Jaeger UI can open.
    #[arg(long, global = true, env = "ASTRARIUM_TRACE_FILE", value_name = "PATH")]
    pub trace_file: Option<PathBuf>,

    /// The command to run.
    #[command(subcommand)]
    pub command: Command,
}

/// Log output format.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum LogFormat {
    /// Human-readable logs on stderr.
    #[default]
    Text,
    /// Newline-delimited JSON logs on stderr.
    Json,
}

/// Optional suite manifest path accepted after a subcommand.
#[derive(Debug, Args)]
pub(crate) struct ManifestConfigArg {
    /// The suite manifest.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
}

impl ManifestConfigArg {
    const fn path(&self) -> Option<&PathBuf> {
        self.config.as_ref()
    }
}

/// Top-level commands.
#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Evaluate repository change scopes for CI gates.
    Changes(ChangesArgs),
    /// Select the apps affected by a change.
    Plan(PlanArgs),
    /// Deploy one or more apps into a test cluster.
    Run(RunArgs),
    /// Deploy an app, then upgrade it in place.
    Upgrade(UpgradeArgs),
    /// Render an app and write the packaged chart.
    Render(RenderArgs),
    /// Manage test clusters.
    Cluster(ClusterArgs),
    /// Check tools, configuration and connectivity.
    Doctor(DoctorArgs),
    /// Work with the suite manifest.
    Manifest(ManifestArgs),
    /// Print the Astrarium version.
    Version,
    /// Generate shell completions.
    Completions {
        /// The target shell.
        shell: Shell,
    },
}

/// Arguments for `astrarium changes`.
#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct ChangesArgs {
    /// Repository change-scope configuration. Relative paths are resolved from
    /// the current working directory. Paths must be clean relative or absolute
    /// paths without `.` or `..` components.
    #[arg(
        id = "changes_config",
        long = "config",
        value_name = "PATH",
        default_value = ".github/changes.toml"
    )]
    pub changes_config: PathBuf,
    /// The scope to evaluate.
    #[arg(
        long,
        value_name = "NAME",
        conflicts_with = "list_scopes",
        required_unless_present = "list_scopes"
    )]
    pub scope: Option<String>,
    /// List configured scopes instead of evaluating one.
    #[arg(long)]
    pub list_scopes: bool,
    /// Explicit diff base revision. Overrides GitHub event resolution.
    #[arg(long, value_name = "REV")]
    pub base: Option<String>,
    /// Explicit diff head revision. Overrides GitHub event resolution.
    #[arg(long, value_name = "REV")]
    pub head: Option<String>,
    /// Resolve the diff range from GitHub Actions environment and event JSON.
    #[arg(long)]
    pub github: bool,
    /// Force a full run with reason `all`.
    #[arg(long)]
    pub all: bool,
    /// Emit one JSON document to stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `astrarium plan`.
#[derive(Debug, Args)]
pub(crate) struct PlanArgs {
    /// The diff base revision. Defaults to the previous-run head when it is an
    /// ancestor, then `project.base_branch`, then `HEAD^`.
    #[arg(long, value_name = "REV")]
    pub base: Option<String>,
    /// A previous-run JSON file from CI. Apps that failed, were cancelled or
    /// were skipped are selected again.
    #[arg(long, value_name = "JSON")]
    pub previous_results: Option<PathBuf>,
    /// Select a specific app. Repeat for several apps.
    #[arg(long = "app", value_name = "NAME")]
    pub apps: Vec<String>,
    /// Select every app.
    #[arg(long)]
    pub all: bool,
    /// Emit the machine-readable plan and matrix instead of the human summary.
    #[arg(long)]
    pub json: bool,
    /// Write `matrix` and `has_apps` to this file. Defaults to `$GITHUB_OUTPUT`
    /// when that environment variable is set.
    #[arg(long, value_name = "PATH")]
    pub github_output: Option<PathBuf>,
    /// Append a Markdown summary to this file. Defaults to
    /// `$GITHUB_STEP_SUMMARY` when that environment variable is set.
    #[arg(long, value_name = "PATH")]
    pub step_summary: Option<PathBuf>,
    /// Suite manifest override after the subcommand.
    #[command(flatten)]
    pub manifest_config: ManifestConfigArg,
}

/// Cluster lifecycle flags shared by suite commands.
#[derive(Debug, Args)]
pub(crate) struct ClusterFlags {
    /// Keep the cluster after a successful run.
    #[arg(long)]
    pub keep_cluster: bool,
    /// Reuse an existing cluster instead of creating one.
    #[arg(long)]
    pub reuse_cluster: bool,
}

/// Arguments for `astrarium run`.
#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct RunArgs {
    /// The app to deploy. Repeat for several apps.
    #[arg(long = "app", value_name = "NAME")]
    pub apps: Vec<String>,
    /// Deploy every app in the suite.
    #[arg(long)]
    pub all: bool,
    /// Cluster lifecycle flags.
    #[command(flatten)]
    pub cluster: ClusterFlags,
    /// Fail as soon as a container is in a fatal crash loop.
    #[arg(long)]
    pub fast_fail: bool,
    /// Suite manifest override after the subcommand.
    #[command(flatten)]
    pub manifest_config: ManifestConfigArg,
}

/// Arguments for `astrarium upgrade`.
#[derive(Debug, Args)]
pub(crate) struct UpgradeArgs {
    /// The app to deploy and upgrade.
    #[arg(long = "app", value_name = "NAME")]
    pub app: String,
    /// Cluster lifecycle flags.
    #[command(flatten)]
    pub cluster: ClusterFlags,
    /// Skip the normal suite run and test an already deployed app.
    #[arg(long)]
    pub no_deploy: bool,
    /// Suite manifest override after the subcommand.
    #[command(flatten)]
    pub manifest_config: ManifestConfigArg,
}

/// Arguments for `astrarium render`.
#[derive(Debug, Args)]
pub(crate) struct RenderArgs {
    /// The app to render.
    #[arg(long = "app", value_name = "NAME")]
    pub app: String,
    /// The output directory. Defaults to `.astrarium/render/<app>` under the
    /// project root.
    #[arg(long, value_name = "DIR")]
    pub output: Option<PathBuf>,
    /// Override the packaged chart version. Defaults to the chart's version,
    /// or `0.0.0` for a generated Kustomize wrapper.
    #[arg(long, value_name = "SEMVER")]
    pub chart_version: Option<String>,
    /// Suite manifest override after the subcommand.
    #[command(flatten)]
    pub manifest_config: ManifestConfigArg,
}

/// Arguments for `astrarium cluster`.
#[derive(Debug, Args)]
pub(crate) struct ClusterArgs {
    /// The cluster command.
    #[command(subcommand)]
    pub command: ClusterCommand,
    /// Suite manifest override after the subcommand.
    #[command(flatten)]
    pub manifest_config: ManifestConfigArg,
}

/// Cluster subcommands.
#[derive(Debug, Subcommand)]
pub(crate) enum ClusterCommand {
    /// Create a test cluster.
    Create {
        /// Override the cluster name.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// Override the kubeconfig path.
        ///
        /// Defaults to the first `KUBECONFIG` entry, then to
        /// `cluster.kubeconfig` from the manifest.
        #[arg(long, value_name = "PATH")]
        kubeconfig: Option<PathBuf>,
        /// Reuse an existing cluster instead of creating one.
        #[arg(long)]
        reuse: bool,
        /// Override the kind node image.
        #[arg(long, value_name = "IMAGE")]
        node_image: Option<String>,
        /// Suite manifest override after the subcommand.
        #[command(flatten)]
        manifest_config: ManifestConfigArg,
    },
    /// Delete a test cluster.
    Delete {
        /// The cluster name.
        #[arg(value_name = "NAME")]
        name: String,
        /// Suite manifest override after the subcommand.
        #[command(flatten)]
        manifest_config: ManifestConfigArg,
    },
    /// List test clusters.
    List {
        /// Suite manifest override after the subcommand.
        #[command(flatten)]
        manifest_config: ManifestConfigArg,
    },
}

/// Arguments for `astrarium doctor`.
#[derive(Debug, Args)]
pub(crate) struct DoctorArgs {
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    /// Treat a missing manifest as an error.
    #[arg(long)]
    pub require_config: bool,
    /// Skip the optional Jaeger and registry mirror reachability checks.
    #[arg(long)]
    pub skip_services: bool,
    /// Suite manifest override after the subcommand.
    #[command(flatten)]
    pub manifest_config: ManifestConfigArg,
}

/// Arguments for `astrarium manifest`.
#[derive(Debug, Args)]
pub(crate) struct ManifestArgs {
    /// The manifest subcommand.
    #[command(subcommand)]
    pub command: ManifestCommand,
    /// Suite manifest override after the subcommand.
    #[command(flatten)]
    pub manifest_config: ManifestConfigArg,
}

/// Manifest subcommands.
#[derive(Debug, Subcommand)]
pub(crate) enum ManifestCommand {
    /// Parse and validate the manifest and its referenced paths.
    Validate {
        /// Suite manifest override after the subcommand.
        #[command(flatten)]
        manifest_config: ManifestConfigArg,
    },
    /// Print the JSON schema for `astrarium.toml`.
    Schema {
        /// Suite manifest override after the subcommand.
        #[command(flatten)]
        manifest_config: ManifestConfigArg,
    },
}

impl Cli {
    /// Returns the effective suite manifest path after applying subcommand overrides.
    #[must_use]
    pub(crate) fn effective_config(&self) -> PathBuf {
        let override_path = match &self.command {
            Command::Plan(args) => args.manifest_config.path(),
            Command::Run(args) => args.manifest_config.path(),
            Command::Upgrade(args) => args.manifest_config.path(),
            Command::Render(args) => args.manifest_config.path(),
            Command::Doctor(args) => args.manifest_config.path(),
            Command::Changes(_) | Command::Version | Command::Completions { .. } => None,
            Command::Cluster(args) => match &args.command {
                ClusterCommand::Create {
                    manifest_config, ..
                }
                | ClusterCommand::Delete {
                    manifest_config, ..
                }
                | ClusterCommand::List { manifest_config } => manifest_config
                    .path()
                    .or_else(|| args.manifest_config.path()),
            },
            Command::Manifest(args) => match &args.command {
                ManifestCommand::Validate { manifest_config }
                | ManifestCommand::Schema { manifest_config } => manifest_config
                    .path()
                    .or_else(|| args.manifest_config.path()),
            },
        };
        override_path
            .cloned()
            .unwrap_or_else(|| self.config.clone())
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::{Cli, Command};

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).expect("valid CLI arguments")
    }

    #[test]
    fn run_cluster_flags_default_to_false() {
        let cli = parse(&["astrarium", "run", "--app", "demo"]);
        let Command::Run(args) = cli.command else {
            panic!("expected run command");
        };
        assert!(!args.cluster.keep_cluster);
        assert!(!args.cluster.reuse_cluster);
    }

    #[test]
    fn run_parses_cluster_flags() {
        let cli = parse(&[
            "astrarium",
            "run",
            "--all",
            "--keep-cluster",
            "--reuse-cluster",
        ]);
        let Command::Run(args) = cli.command else {
            panic!("expected run command");
        };
        assert!(args.all);
        assert!(args.cluster.keep_cluster);
        assert!(args.cluster.reuse_cluster);
    }

    #[test]
    fn upgrade_cluster_flags_default_to_false() {
        let cli = parse(&["astrarium", "upgrade", "--app", "demo"]);
        let Command::Upgrade(args) = cli.command else {
            panic!("expected upgrade command");
        };
        assert_eq!(args.app, "demo");
        assert!(!args.cluster.keep_cluster);
        assert!(!args.cluster.reuse_cluster);
    }

    #[test]
    fn upgrade_parses_cluster_flags() {
        let cli = parse(&[
            "astrarium",
            "upgrade",
            "--app",
            "demo",
            "--keep-cluster",
            "--reuse-cluster",
        ]);
        let Command::Upgrade(args) = cli.command else {
            panic!("expected upgrade command");
        };
        assert!(args.cluster.keep_cluster);
        assert!(args.cluster.reuse_cluster);
    }
}
