//! Options for one suite run.

/// Options for one suite run.
#[derive(Clone, Debug)]
pub struct RunOptions {
    /// Keep the cluster after a successful run.
    ///
    /// This is the run-level control: [`run_suite`](super::run_suite) passes it
    /// to [`KindCluster::cleanup`](astrarium_kube::cluster::KindCluster::cleanup),
    /// which never deletes a cluster this run reused. A manifest's `cluster.keep`
    /// is a command-line convenience that front ends fold into this field.
    pub keep_cluster: bool,
    /// Reuse an existing cluster instead of creating one.
    pub reuse_cluster: bool,
    /// Fail as soon as a pod is in a fatal crash loop.
    pub fast_fail: bool,
    /// The unique run ID, shared with telemetry and diagnostics.
    pub run_id: String,
}
