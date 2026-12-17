//! Application specs and their renderer and sync-policy options.
//!
//! Upgrade-test configuration lives in the `upgrade` child module and
//! post-sync or probe expectations live in `expectations`; their public types
//! are re-exported here so existing paths stay stable.

mod expectations;
mod spec;
mod upgrade;

pub use expectations::{PrometheusTargets, ResourceRef, StaleProbeResources};
pub use spec::{AppSpec, HelmOptions, KustomizeOptions, RendererKind, SyncPolicySpec};
pub use upgrade::{UpgradeSecurityProfile, UpgradeSpec, default_upgrade_timeout};
