//! Command-line arguments.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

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

/// Commands supported by `revendor`.
#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Check the catalog, locks, files and references offline.
    Check,
    /// Show upstream versions and whether an update is available.
    Outdated {
        /// Only report this component.
        component: Option<String>,
        /// Include breaking versions in the report.
        #[arg(long)]
        allow_major: bool,
    },
    /// Build a change set for a component.
    Plan {
        /// Component name.
        component: String,
        /// Target version (without the tag prefix).
        #[arg(long, conflicts_with = "latest")]
        to: Option<String>,
        /// Select the newest allowed release.
        #[arg(long)]
        latest: bool,
        /// Allow breaking version bumps.
        #[arg(long)]
        allow_major: bool,
        /// Allow a release that removes CRDs, deleting stored resources.
        #[arg(long)]
        allow_crd_removal: bool,
        /// Ignore an open human pull request for this component.
        #[arg(long)]
        ignore_in_flight: bool,
        /// Force a fresh change set even if the bot pull request is mergeable.
        #[arg(long)]
        refresh: bool,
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
        /// Component name.
        component: String,
        /// Target version (without the tag prefix).
        #[arg(long, conflicts_with = "latest")]
        to: Option<String>,
        /// Select the newest allowed release.
        #[arg(long)]
        latest: bool,
        /// Allow breaking version bumps.
        #[arg(long)]
        allow_major: bool,
        /// Allow a release that removes CRDs, deleting stored resources.
        #[arg(long)]
        allow_crd_removal: bool,
        /// Ignore an open human pull request for this component.
        #[arg(long)]
        ignore_in_flight: bool,
        /// Force a fresh change set even if the bot pull request is mergeable.
        #[arg(long)]
        refresh: bool,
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

    use super::Cli;

    #[test]
    fn cache_flags_default_to_enabled_and_memory_only() {
        let cli = Cli::try_parse_from(["revendor", "check"]).expect("parse CLI");
        assert!(!cli.no_cache);
        assert!(cli.cache_dir.is_none());
    }

    #[test]
    fn accepts_no_cache_after_the_subcommand() {
        let cli = Cli::try_parse_from(["revendor", "verify", "--no-cache"]).expect("parse CLI");
        assert!(cli.no_cache);
    }

    #[test]
    fn accepts_cache_dir_after_the_subcommand() {
        let cli = Cli::try_parse_from(["revendor", "outdated", "--cache-dir", "/tmp/cache"])
            .expect("parse CLI");
        assert_eq!(cli.cache_dir.as_deref(), Some(Path::new("/tmp/cache")));
    }
}
