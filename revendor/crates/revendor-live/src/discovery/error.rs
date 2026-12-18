//! Discovery error diagnostics.

use thiserror::Error;

/// Failure while walking or inspecting a repository for live dependencies.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[must_use]
pub enum DiscoveryError {
    /// A filesystem entry could not be walked.
    #[error("discovery: {path}: {message}")]
    File {
        /// Repository-relative path or scanned directory.
        path: String,
        /// Underlying failure description.
        message: String,
    },
    /// A declaration, YAML file, or manager candidate failed validation.
    #[error("{file}: {locator}: {message}")]
    Diagnostic {
        /// Repository-relative file.
        file: String,
        /// YAML path or structural locator.
        locator: String,
        /// Why the value was rejected.
        message: String,
    },
    /// Two different dependency identities derived the same dependency ID.
    #[error("discovery: dependency ID {name:?} collides between {first} and {second}")]
    DependencyIdCollision {
        /// Colliding dependency ID.
        name: String,
        /// First identity that claimed the ID.
        first: String,
        /// Second identity that derived the same ID.
        second: String,
    },
    /// Two occurrences claim the same semantic file locator.
    #[error("{file}: duplicate occurrence locator {locator}: {detail}")]
    LocatorConflict {
        /// Repository-relative file.
        file: String,
        /// Semantic locator label.
        locator: String,
        /// Detail describing the conflicting candidate.
        detail: String,
    },
}

impl DiscoveryError {
    pub(crate) fn diagnostic(
        file: impl Into<String>,
        locator: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::Diagnostic {
            file: file.into(),
            locator: locator.into(),
            message: message.into(),
        }
    }
}
