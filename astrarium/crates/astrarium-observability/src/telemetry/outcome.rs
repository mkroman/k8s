//! Run and task outcome values.
//!
//! These values are shared by trace attributes and diagnostics. Their string
//! forms follow the OpenTelemetry CI/CD conventions, so they are part of the
//! trace contract.

use serde::{Deserialize, Serialize};

/// The final result of a pipeline run or task.
///
/// The values match the OpenTelemetry CI/CD conventions and are part of the
/// trace contract; do not add free-form messages here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunResult {
    /// The run or task succeeded.
    Success,
    /// The run or task failed.
    Failure,
    /// A timeout expired.
    Timeout,
    /// The run was cancelled.
    Cancellation,
    /// An unexpected error occurred.
    Error,
    /// The run or task was skipped.
    #[default]
    Skip,
}

impl RunResult {
    /// Returns the semantic-convention value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Timeout => "timeout",
            Self::Cancellation => "cancellation",
            Self::Error => "error",
            Self::Skip => "skip",
        }
    }
}

/// A low-cardinality error class for the `error.type` attribute.
///
/// Error messages can contain Secrets, command output and high-cardinality
/// identifiers, so only these classes are exported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorType {
    /// An external command (`helm`, `kustomize` or `kind`) failed.
    Command,
    /// A deadline expired.
    Timeout,
    /// A Kubernetes API operation failed.
    Kubernetes,
    /// Chart rendering or packaging failed.
    Render,
    /// The manifest is invalid.
    Manifest,
    /// Argo CD reported a failure.
    Argocd,
    /// A post-sync probe failed.
    Probe,
    /// Diagnostics could not be collected or written.
    Diagnostics,
    /// The kind cluster could not be created or deleted.
    Cluster,
    /// A container image could not be verified or pulled.
    Image,
    /// Astrarium configuration is invalid.
    Config,
    /// An unexpected internal error occurred.
    Internal,
}

impl ErrorType {
    /// Returns the `error.type` value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Command => "astrarium.command",
            Self::Timeout => "astrarium.timeout",
            Self::Kubernetes => "astrarium.kubernetes",
            Self::Render => "astrarium.render",
            Self::Manifest => "astrarium.manifest",
            Self::Argocd => "astrarium.argocd",
            Self::Probe => "astrarium.probe",
            Self::Diagnostics => "astrarium.diagnostics",
            Self::Cluster => "astrarium.cluster",
            Self::Image => "astrarium.image",
            Self::Config => "astrarium.config",
            Self::Internal => "astrarium.internal",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_and_error_types_have_stable_low_cardinality_values() {
        assert_eq!(RunResult::Success.as_str(), "success");
        assert_eq!(RunResult::Cancellation.as_str(), "cancellation");
        assert_eq!(ErrorType::Kubernetes.as_str(), "astrarium.kubernetes");
        assert_eq!(ErrorType::Command.as_str(), "astrarium.command");
        assert_eq!(ErrorType::Image.as_str(), "astrarium.image");
    }
}
