//! Shared orchestration scaffolding for the suite commands.

use std::sync::Arc;

use astrarium_observability::telemetry::{self as observability, ErrorType, RunResult, RunSpan};
use astrarium_runtime::run::{ClusterMode, RunError};
use astrarium_runtime::upgrade::UpgradeError;
use astrarium_suite::AppName;
use astrarium_suite::Manifest;
use astrarium_suite::clock::{Clock, SystemClock};
use astrarium_suite::plan::SelectionRequest;
use astrarium_toolchain::command::{CommandRunner, RealCommandRunner};
use miette::Report;
use tracing::Span;

use crate::cli::ClusterFlags;

use super::telemetry;

/// Resolves the cluster lifecycle mode from command-line flags and manifest
/// defaults.
#[must_use]
pub(super) const fn cluster_mode(manifest: &Manifest, flags: &ClusterFlags) -> ClusterMode {
    ClusterMode::new(
        flags.keep_cluster || manifest.cluster.keep,
        flags.reuse_cluster || manifest.cluster.reuse,
    )
}

/// Builds a selection request for explicitly named apps or `--all`.
#[must_use]
pub(super) const fn explicit_selection(apps: Vec<AppName>, all: bool) -> SelectionRequest {
    SelectionRequest {
        base: None,
        head: None,
        previous_results: None,
        apps,
        all,
    }
}

/// Constructs the production command runner and system clock.
#[must_use]
pub(super) fn dependencies() -> (Arc<dyn CommandRunner>, Arc<dyn Clock>) {
    (Arc::new(RealCommandRunner), Arc::new(SystemClock))
}

/// The run identifier and root span shared by suite commands.
pub(super) struct SuiteRun {
    run_id: String,
    span: RunSpan,
}

impl SuiteRun {
    /// Starts a root span for one suite run.
    #[must_use]
    pub(super) fn start(manifest: &Manifest) -> Self {
        let run_id = observability::new_run_id();
        let span = RunSpan::start(&manifest.project.name, &run_id);
        Self { run_id, span }
    }

    /// Returns the unique run identifier.
    #[must_use]
    pub(super) fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Returns the root span used to instrument the runtime future.
    #[must_use]
    pub(super) const fn span(&self) -> &Span {
        self.span.span()
    }

    /// Records a successful run.
    pub(super) fn record_success(&self) {
        self.span.record_result(RunResult::Success);
    }

    /// Records a failed suite run and maps it into a diagnostic.
    #[must_use]
    pub(super) fn record_run_error(&self, error: &RunError) -> Report {
        self.record_failure(telemetry::run_error_type(error));
        miette::miette!("{error}")
    }

    /// Records a failed upgrade run and maps it into a diagnostic.
    #[must_use]
    pub(super) fn record_upgrade_error(&self, error: &UpgradeError) -> Report {
        self.record_failure(telemetry::upgrade_error_type(error));
        miette::miette!("{error}")
    }

    fn record_failure(&self, error_type: ErrorType) {
        self.span.record_error(error_type);
        self.span.record_result(RunResult::Error);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use astrarium_runtime::run::ClusterMode;
    use astrarium_suite::Manifest;

    use crate::cli::ClusterFlags;

    fn manifest_with_cluster(cluster: &str) -> Manifest {
        let source = format!(
            r#"
[project]
name = "test"
root = "."

[cluster]
{cluster}

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []
"#
        );
        Manifest::from_toml_str(&source, Path::new(".")).expect("valid manifest")
    }

    fn flags(keep_cluster: bool, reuse_cluster: bool) -> ClusterFlags {
        ClusterFlags {
            keep_cluster,
            reuse_cluster,
        }
    }

    #[test]
    fn defaults_to_ephemeral_cluster() {
        let manifest = manifest_with_cluster("");
        assert_eq!(
            super::cluster_mode(&manifest, &flags(false, false)),
            ClusterMode::Ephemeral
        );
    }

    #[test]
    fn command_flags_override_manifest_defaults() {
        let manifest = manifest_with_cluster("keep = true\nreuse = true");
        assert_eq!(
            super::cluster_mode(&manifest, &flags(false, false)),
            ClusterMode::Reuse
        );
        assert_eq!(
            super::cluster_mode(&manifest_with_cluster("keep = true"), &flags(false, false)),
            ClusterMode::Keep
        );
        assert_eq!(
            super::cluster_mode(&manifest_with_cluster(""), &flags(true, false)),
            ClusterMode::Keep
        );
        assert_eq!(
            super::cluster_mode(&manifest_with_cluster(""), &flags(false, true)),
            ClusterMode::Reuse
        );
        assert_eq!(
            super::cluster_mode(&manifest_with_cluster(""), &flags(true, true)),
            ClusterMode::Reuse
        );
    }
}
