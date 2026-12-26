//! Options for one suite run and the cluster lifecycle they select.

use astrarium_observability::telemetry;

/// The lifecycle of the kind cluster used by one run.
///
/// The command front ends resolve the CLI flags and the manifest's
/// `cluster.keep` / `cluster.reuse` with [`ClusterMode::new`], so the run and
/// upgrade pipelines only ever look at the resulting mode.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ClusterMode {
    /// Create a cluster and delete it after a successful run.
    #[default]
    Ephemeral,
    /// Create a cluster and keep it after the run.
    Keep,
    /// Reuse the existing cluster; never delete it.
    Reuse,
}

impl ClusterMode {
    /// Resolves the keep and reuse flags into one mode.
    ///
    /// Reuse wins over keep: a reused cluster was never created by this run,
    /// so asking to keep it changes nothing.
    #[must_use]
    pub const fn new(keep: bool, reuse: bool) -> Self {
        if reuse {
            Self::Reuse
        } else if keep {
            Self::Keep
        } else {
            Self::Ephemeral
        }
    }

    /// Whether the run reuses an existing cluster instead of creating one.
    #[must_use]
    pub const fn reuse(self) -> bool {
        matches!(self, Self::Reuse)
    }

    /// Whether the cluster survives a successful run.
    ///
    /// Both [`Keep`](Self::Keep) and [`Reuse`](Self::Reuse) leave the cluster
    /// in place; only [`Ephemeral`](Self::Ephemeral) deletes a cluster this run
    /// created.
    #[must_use]
    pub const fn keeps_cluster(self) -> bool {
        matches!(self, Self::Keep | Self::Reuse)
    }
}

/// Options for one suite run.
#[derive(Clone, Debug)]
pub struct RunOptions {
    /// How the run creates, reuses or deletes the cluster.
    pub cluster: ClusterMode,
    /// Fail as soon as a pod is in a fatal crash loop.
    pub fast_fail: bool,
    /// Skip the manifest's image preflight and host image pre-pull phase.
    pub skip_image_preflight: bool,
    /// The unique run ID, shared with telemetry and diagnostics.
    pub run_id: String,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            cluster: ClusterMode::default(),
            fast_fail: false,
            skip_image_preflight: false,
            run_id: telemetry::new_run_id(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ClusterMode, RunOptions};

    #[test]
    fn reuse_wins_over_keep() {
        assert_eq!(ClusterMode::new(true, true), ClusterMode::Reuse);
    }

    #[test]
    fn keep_without_reuse_is_keep() {
        assert_eq!(ClusterMode::new(true, false), ClusterMode::Keep);
    }

    #[test]
    fn reuse_without_keep_is_reuse() {
        assert_eq!(ClusterMode::new(false, true), ClusterMode::Reuse);
    }

    #[test]
    fn neither_flag_is_ephemeral() {
        assert_eq!(ClusterMode::new(false, false), ClusterMode::Ephemeral);
    }

    #[test]
    fn default_is_ephemeral() {
        assert_eq!(ClusterMode::default(), ClusterMode::Ephemeral);
    }

    #[test]
    fn reuse_is_only_true_for_reuse() {
        assert!(ClusterMode::Reuse.reuse());
        assert!(!ClusterMode::Keep.reuse());
        assert!(!ClusterMode::Ephemeral.reuse());
    }

    #[test]
    fn keeps_cluster_covers_keep_and_reuse() {
        assert!(ClusterMode::Keep.keeps_cluster());
        assert!(ClusterMode::Reuse.keeps_cluster());
        assert!(!ClusterMode::Ephemeral.keeps_cluster());
    }

    #[test]
    fn run_options_do_not_skip_image_preflight_by_default() {
        assert!(!RunOptions::default().skip_image_preflight);
    }
}
