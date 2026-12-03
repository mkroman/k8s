//! Options for one upgrade run.

/// Options for one upgrade run.
#[derive(Clone, Debug)]
pub struct UpgradeOptions {
    /// Keep the cluster after a successful run.
    pub keep_cluster: bool,
    /// Reuse an existing cluster instead of creating one.
    pub reuse_cluster: bool,
    /// Skip the normal suite run and assume the app is already deployed.
    pub skip_run: bool,
    /// The unique run ID, shared with telemetry and diagnostics.
    pub run_id: String,
}
