//! Error types for the domain crate.

use std::io::Error as IoError;
use std::path::PathBuf;

use globset::Error as GlobError;
use serde_json::Error as JsonError;
use thiserror::Error;
use toml::de::Error as TomlDeError;
use toml::ser::Error as TomlSerError;

use crate::catalog::{CatalogError, ComponentError};
use crate::changeset::ChangeSetError;
use crate::dependency_lock::DependencyLockError;
use crate::duration::DurationError;
use crate::lock::LockError;

/// Result alias used throughout `revendor-core`.
pub type Result<T> = std::result::Result<T, CoreError>;

/// Errors raised while loading, planning, or applying updates.
#[derive(Debug, Error)]
#[must_use]
pub enum CoreError {
    /// A file could not be read.
    #[error("failed to read {path}: {source}")]
    Read {
        /// Path that could not be read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: IoError,
    },
    /// A file could not be written.
    #[error("failed to write {path}: {source}")]
    Write {
        /// Path that could not be written.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: IoError,
    },
    /// A file could not be deleted.
    #[error("failed to delete {path}: {source}")]
    Delete {
        /// Path that could not be deleted.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: IoError,
    },
    /// The catalog is syntactically valid but semantically wrong.
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    /// A component is misconfigured or cannot be updated as described.
    #[error(transparent)]
    Component(#[from] ComponentError),
    /// A lock file is invalid or inconsistent.
    #[error(transparent)]
    Lock(#[from] LockError),
    /// A live dependency lock file is invalid or inconsistent.
    #[error(transparent)]
    DependencyLock(#[from] DependencyLockError),
    /// A change set is invalid, refused, or failed an assertion.
    #[error(transparent)]
    ChangeSet(#[from] ChangeSetError),
    /// A TOML file could not be parsed.
    #[error("invalid TOML in {path}: {source}")]
    TomlRead {
        /// Path that could not be parsed.
        path: PathBuf,
        /// Parser error.
        #[source]
        source: TomlDeError,
    },
    /// A TOML document could not be serialised.
    #[error("failed to encode TOML: {0}")]
    TomlWrite(#[from] TomlSerError),
    /// A JSON document could not be parsed or serialised.
    #[error("invalid JSON: {0}")]
    Json(#[from] JsonError),
    /// A catalog or lock path escapes the repository.
    #[error("unsafe path: {path}")]
    UnsafePath {
        /// The offending path.
        path: String,
    },
    /// A glob pattern could not be parsed.
    #[error("invalid glob pattern {pattern:?}: {source}")]
    InvalidGlob {
        /// The offending glob pattern.
        pattern: String,
        /// Underlying glob parser error.
        #[source]
        source: GlobError,
    },
    /// An I/O operation failed without a more specific context.
    #[error("I/O error: {0}")]
    Io(#[from] IoError),
}

impl From<DurationError> for CoreError {
    fn from(source: DurationError) -> Self {
        // Durations are only configured by the catalog, so report them with
        // the catalog context users see for settings and component cooldowns.
        Self::Catalog(CatalogError::from(source))
    }
}

#[cfg(test)]
mod tests {
    use super::CoreError;
    use crate::catalog::{CatalogError, ComponentError};
    use crate::duration::DurationError;
    use crate::lock::LockError;

    #[test]
    fn domain_errors_keep_their_user_facing_context() {
        assert_eq!(
            CoreError::from(CatalogError::Empty).to_string(),
            "invalid catalog: the catalog has no components or declarations"
        );
        assert_eq!(
            CoreError::from(DurationError::UnknownUnit {
                unit: 'x',
                text: "1x".to_owned(),
            })
            .to_string(),
            "invalid catalog: invalid duration unit 'x' in \"1x\""
        );
        assert_eq!(
            CoreError::from(ComponentError::InvalidName {
                component: "demo".to_owned(),
            })
            .to_string(),
            "component demo: name must contain only ASCII letters, digits and hyphens"
        );
        assert_eq!(
            CoreError::from(LockError::Format {
                component: "demo".to_owned(),
                format: 2,
                expected: 1,
            })
            .to_string(),
            "invalid lock for demo: unsupported format 2, expected 1"
        );
    }
}
