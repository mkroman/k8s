//! Telemetry error classification for the orchestrator commands.

use astrarium_observability::telemetry::ErrorType;
use astrarium_runtime::run::RunError;
use astrarium_runtime::upgrade::UpgradeError;

/// Maps a suite run failure onto its telemetry error type.
#[must_use]
pub(super) const fn run_error_type(error: &RunError) -> ErrorType {
    match error {
        RunError::Cluster(_) => ErrorType::Cluster,
        RunError::ImagePreflight { .. } | RunError::ImagePrepull { .. } => ErrorType::Image,
        RunError::Render(_) => ErrorType::Render,
        RunError::Install(_) | RunError::Argo(_) | RunError::AppFailed { .. } => ErrorType::Argocd,
        RunError::Kube(_) => ErrorType::Kubernetes,
        RunError::Probe(_) => ErrorType::Probe,
        RunError::Diagnostics(_) => ErrorType::Diagnostics,
        RunError::Manifest(_)
        | RunError::ValueError(_)
        | RunError::Config(_)
        | RunError::MissingApp(_)
        | RunError::MissingNamespace(_)
        | RunError::MissingProject(_)
        | RunError::MissingChart(_) => ErrorType::Manifest,
        RunError::Io { .. } => ErrorType::Internal,
    }
}

/// Maps an upgrade failure onto its telemetry error type.
#[must_use]
pub(super) const fn upgrade_error_type(error: &UpgradeError) -> ErrorType {
    match error {
        UpgradeError::Run(error) => run_error_type(error),
        UpgradeError::Kube(_) | UpgradeError::Check(_) => ErrorType::Kubernetes,
        UpgradeError::Render(_) => ErrorType::Render,
        UpgradeError::Cluster(_) => ErrorType::Cluster,
        UpgradeError::Manifest(_)
        | UpgradeError::Value(_)
        | UpgradeError::MissingApp(_)
        | UpgradeError::NotConfigured { .. }
        | UpgradeError::Disabled { .. }
        | UpgradeError::NotHelm { .. } => ErrorType::Manifest,
        UpgradeError::Command(_) | UpgradeError::Io { .. } => ErrorType::Internal,
    }
}
