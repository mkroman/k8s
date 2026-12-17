//! Command-line arguments.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

/// Command-line interface for `revendor`.
#[derive(Debug, Parser)]
#[command(
    name = "revendor",
    version,
    about = "Keep vendored upstream manifests in step with their releases"
)]
pub(crate) struct Cli {
    /// Repository root.
    #[arg(long, default_value = ".", global = true)]
    pub(crate) repo_root: PathBuf,
    /// Catalog path relative to the repository root.
    #[arg(long, default_value = "revendor/catalog.toml", global = true)]
    pub(crate) catalog: String,
    /// Emit machine-readable JSON where supported.
    #[arg(long, global = true)]
    pub(crate) json: bool,
    /// Commit the change set is planned against; defaults to the local HEAD.
    #[arg(long, global = true)]
    pub(crate) base: Option<String>,
    /// Bypass the upstream cache for both reads and writes.
    #[arg(long, global = true)]
    pub(crate) no_cache: bool,
    /// Use a persistent upstream cache stored under this directory.
    #[arg(long, value_name = "PATH", global = true)]
    pub(crate) cache_dir: Option<PathBuf>,
    #[command(subcommand)]
    pub(crate) command: Command,
}

/// Arguments shared by the `plan` and `update` commands.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each bool maps to an independent clap flag"
)]
#[derive(Debug, Args)]
pub(crate) struct PlanArgs {
    /// Component or group name.
    pub(crate) component: String,
    /// Target version (without the tag prefix).
    #[arg(long, conflicts_with = "latest")]
    pub(crate) to: Option<String>,
    /// Select the newest allowed release.
    #[arg(long)]
    pub(crate) latest: bool,
    /// Allow breaking version bumps.
    #[arg(long)]
    pub(crate) allow_major: bool,
    /// Allow a release that removes CRDs, deleting stored resources.
    #[arg(long)]
    pub(crate) allow_crd_removal: bool,
    /// Ignore an open human pull request for this component.
    #[arg(long)]
    pub(crate) ignore_in_flight: bool,
    /// Force a fresh change set even if the bot pull request is mergeable.
    #[arg(long)]
    pub(crate) refresh: bool,
}

/// Commands supported by `revendor`.
#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Check the catalog, locks, files and references offline.
    Check,
    /// Discover live dependency candidates in the repository.
    Discover,
    /// Explain one discovered live dependency.
    Explain {
        /// Dependency ID to explain.
        target: String,
    },
    /// Show upstream versions and whether an update is available.
    Outdated {
        /// Only report this component.
        component: Option<String>,
        /// Include breaking versions in the report.
        #[arg(long)]
        allow_major: bool,
    },
    /// Build a change set for a component or configured group.
    Plan {
        /// Plan arguments.
        #[command(flatten)]
        plan: PlanArgs,
        /// Write the change set to this path instead of only printing it.
        #[arg(long)]
        changeset: Option<PathBuf>,
    },
    /// Apply a change set to the worktree.
    Apply {
        /// Change set path, or `-` for stdin.
        #[arg(long)]
        changeset: String,
    },
    /// Plan and apply an update in one step.
    Update {
        /// Plan arguments.
        #[command(flatten)]
        plan: PlanArgs,
        /// Skip the catalog's validation tasks.
        #[arg(long)]
        no_validate: bool,
    },
    /// Record the current vendored file in a lock without changing it.
    Adopt {
        /// Component name.
        component: String,
        /// Version currently vendored.
        #[arg(long)]
        to: String,
    },
    /// Re-download locked artifacts and prove the recorded digests.
    Verify {
        /// Only verify this component.
        component: Option<String>,
    },
    /// Publish a change set as a branch and pull request.
    Publish {
        /// Change set path, or `-` for stdin.
        #[arg(long)]
        changeset: String,
        /// Print what would happen without changing anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use clap::Parser as _;

    use super::{Cli, Command};

    #[test]
    fn cache_flags_default_to_enabled_and_memory_only() {
        let cli = Cli::try_parse_from(["revendor", "check"]).expect("parse CLI");
        assert!(!cli.no_cache, "caching should be enabled by default");
        assert!(
            cli.cache_dir.is_none(),
            "the default cache should be memory-only"
        );
    }

    #[test]
    fn accepts_no_cache_after_the_subcommand() {
        let cli = Cli::try_parse_from(["revendor", "verify", "--no-cache"]).expect("parse CLI");
        assert!(cli.no_cache, "`--no-cache` should disable caching");
    }

    #[test]
    fn accepts_cache_dir_after_the_subcommand() {
        let cli = Cli::try_parse_from(["revendor", "outdated", "--cache-dir", "/tmp/cache"])
            .expect("parse CLI");
        assert_eq!(cli.cache_dir.as_deref(), Some(Path::new("/tmp/cache")));
    }

    #[test]
    fn parses_discover_with_json_before_and_after_the_subcommand() {
        for arguments in [
            ["revendor", "--json", "discover"],
            ["revendor", "discover", "--json"],
        ] {
            let cli = Cli::try_parse_from(arguments).expect("parse CLI");
            assert!(cli.json, "`--json` should enable JSON output");
            assert!(matches!(cli.command, Command::Discover));
        }
    }

    #[test]
    fn parses_explain_target_and_json() {
        let cli = Cli::try_parse_from(["revendor", "explain", "demo", "--json"])
            .expect("parse explain with trailing json");
        assert!(cli.json, "`--json` after the target should parse");
        let Command::Explain { target } = cli.command else {
            panic!("expected explain command");
        };
        assert_eq!(target, "demo");

        let cli = Cli::try_parse_from(["revendor", "--json", "explain", "demo"])
            .expect("parse explain with leading json");
        assert!(cli.json, "`--json` before the subcommand should parse");
        let Command::Explain { target } = cli.command else {
            panic!("expected explain command");
        };
        assert_eq!(target, "demo");
    }

    #[test]
    fn parses_plan_arguments() {
        let cli = Cli::try_parse_from([
            "revendor",
            "plan",
            "demo",
            "--to",
            "1.2.3",
            "--allow-major",
            "--allow-crd-removal",
            "--ignore-in-flight",
            "--refresh",
            "--changeset",
            "/tmp/changeset.json",
        ])
        .expect("parse CLI");
        let Command::Plan { plan, changeset } = cli.command else {
            panic!("expected plan command");
        };
        assert_eq!(plan.component, "demo");
        assert_eq!(plan.to.as_deref(), Some("1.2.3"));
        assert!(!plan.latest, "`--to` should leave `latest` false");
        assert!(plan.allow_major, "`--allow-major` should be parsed");
        assert!(
            plan.allow_crd_removal,
            "`--allow-crd-removal` should be parsed"
        );
        assert!(
            plan.ignore_in_flight,
            "`--ignore-in-flight` should be parsed"
        );
        assert!(plan.refresh, "`--refresh` should be parsed");
        assert_eq!(changeset.as_deref(), Some(Path::new("/tmp/changeset.json")));
    }

    #[test]
    fn parses_update_arguments() {
        let cli = Cli::try_parse_from([
            "revendor",
            "update",
            "demo",
            "--latest",
            "--allow-major",
            "--allow-crd-removal",
            "--ignore-in-flight",
            "--refresh",
            "--no-validate",
        ])
        .expect("parse CLI");
        let Command::Update { plan, no_validate } = cli.command else {
            panic!("expected update command");
        };
        assert_eq!(plan.component, "demo");
        assert!(plan.to.is_none(), "`--latest` should leave `to` unset");
        assert!(plan.latest, "`--latest` should be parsed");
        assert!(plan.allow_major, "`--allow-major` should be parsed");
        assert!(
            plan.allow_crd_removal,
            "`--allow-crd-removal` should be parsed"
        );
        assert!(
            plan.ignore_in_flight,
            "`--ignore-in-flight` should be parsed"
        );
        assert!(plan.refresh, "`--refresh` should be parsed");
        assert!(no_validate, "`--no-validate` should be parsed");
    }

    #[test]
    fn rejects_to_with_latest_for_plan_and_update() {
        for command in ["plan", "update"] {
            let result =
                Cli::try_parse_from(["revendor", command, "demo", "--to", "1.2.3", "--latest"]);
            assert!(
                result.is_err(),
                "{command} should reject --to with --latest"
            );
        }
    }
}
