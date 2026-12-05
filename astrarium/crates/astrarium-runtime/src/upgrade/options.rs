//! Options for one upgrade run.

use crate::run::ClusterMode;

/// Options for one upgrade run.
#[derive(Clone, Debug)]
pub struct UpgradeOptions {
    /// How the run creates, reuses or deletes the cluster.
    pub cluster: ClusterMode,
    /// Skip the normal suite run and assume the app is already deployed.
    pub skip_run: bool,
    /// The unique run ID, shared with telemetry and diagnostics.
    pub run_id: String,
}
