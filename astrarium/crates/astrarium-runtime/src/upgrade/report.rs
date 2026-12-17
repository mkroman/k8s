//! The upgrade report and its summary.

use std::time::Duration;

use astrarium_suite::AppName;

use crate::run::RunReport;

/// The result of an upgrade run.
#[derive(Clone, Debug)]
pub struct UpgradeReport {
    /// The app that was upgraded.
    pub app: AppName,
    /// The normal Argo CD run that established the app and its prerequisites.
    pub run: RunReport,
    /// The disposable namespace used by the upgrade test.
    pub namespace: String,
    /// The replacement pod that became ready after the restart.
    pub pod: String,
    /// How long the in-cluster upgrade test took.
    pub duration: Duration,
}

impl UpgradeReport {
    /// Renders a concise human-readable summary.
    #[must_use]
    pub fn summary(&self) -> String {
        use std::fmt::Write as _;

        let mut output = self.run.summary();
        let _ = writeln!(
            output,
            "  upgrade {:<20} passed in {:.1}s (namespace {}, pod {})",
            self.app.as_str(),
            self.duration.as_secs_f64(),
            self.namespace,
            self.pod
        );
        output
    }
}
