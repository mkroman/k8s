//! `astrarium upgrade` and the generic in-cluster upgrade test.
//!
//! The command first deploys the app and its prerequisites through the normal
//! Argo CD run path. It then installs the same Helm chart into a disposable
//! `<namespace>-rollout` namespace, upgrades it in place, restarts its pods and
//! verifies that the pod identity changed, a marker written below
//! `upgrade.data_path` survived, and its `PersistentVolumeClaims` kept their
//! identity and bind state. Finally it uninstalls the release and, unless
//! configured otherwise, checks that the PVCs survived the uninstall.
//!
//! The root module re-exports the options, report and error types and
//! [`upgrade_suite`], which lives in `suite`. Those types live in `options`,
//! `report` and `error`; Helm, name derivation, rollout checks and
//! the manifest test fixtures live in their own leaves.

mod checks;
mod error;
mod helm;
mod names;
mod options;
mod report;
mod rollout;
mod suite;

#[cfg(test)]
mod test_support;

pub use error::UpgradeError;
pub(crate) use names::disable_e2e;
pub use options::UpgradeOptions;
pub use report::UpgradeReport;
pub use suite::upgrade_suite;
