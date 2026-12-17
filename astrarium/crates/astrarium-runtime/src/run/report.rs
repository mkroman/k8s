//! Per-app results, the run report and its summary.

use std::path::PathBuf;
use std::time::Duration;

use astrarium_kube::probe::ProbeOutcome;
use astrarium_suite::{AppName, ClusterName};

use astrarium_observability::telemetry::RunResult;

/// The result of one app.
#[derive(Clone, Debug)]
pub struct AppRunResult {
    /// The app name.
    pub app: AppName,
    /// The app result.
    pub result: RunResult,
    /// How long the app took to become healthy.
    pub duration: Duration,
    /// The generic checks that passed.
    pub probe: Option<ProbeOutcome>,
}

/// A completed suite run.
#[derive(Clone, Debug)]
pub struct RunReport {
    /// The cluster name.
    pub cluster: ClusterName,
    /// Per-app results in dependency order.
    pub apps: Vec<AppRunResult>,
    /// Whether the cluster was left running.
    pub kept_cluster: bool,
    /// Diagnostics written for a failure.
    pub diagnostics: Option<PathBuf>,
}

impl RunReport {
    /// Renders a concise human-readable summary.
    #[must_use]
    pub fn summary(&self) -> String {
        use std::fmt::Write as _;

        let mut output = format!("Astrarium run: {}\n", self.cluster);
        for app in &self.apps {
            let _ = writeln!(
                output,
                "  {:<28} {:<10} {:>6.1}s",
                app.app.as_str(),
                app.result.as_str(),
                app.duration.as_secs_f64()
            );
        }
        if self.kept_cluster {
            output.push_str("  cluster kept for inspection\n");
        }
        if let Some(diagnostics) = &self.diagnostics {
            let _ = writeln!(output, "  diagnostics: {}", diagnostics.display());
        }
        output
    }
}
