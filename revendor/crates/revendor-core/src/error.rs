//! Error types for the domain crate.

use std::path::PathBuf;

use thiserror::Error;

/// Result alias used throughout `revendor-core`.
pub type Result<T> = std::result::Result<T, CoreError>;

/// Errors raised while loading, planning, or applying updates.
#[derive(Debug, Error)]
pub enum CoreError {
    /// A file could not be read.
    #[error("failed to read {path}: {source}")]
    Read {
        /// Path that could not be read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// A file could not be written.
    #[error("failed to write {path}: {source}")]
    Write {
        /// Path that could not be written.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// A file could not be deleted.
    #[error("failed to delete {path}: {source}")]
    Delete {
        /// Path that could not be deleted.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The catalog is syntactically valid but semantically wrong.
    #[error("invalid catalog: {message}")]
    Catalog {
        /// Explanation of the problem.
        message: String,
    },
    /// A lock file is invalid or inconsistent.
    #[error("invalid lock for {component}: {message}")]
    Lock {
        /// Component the lock belongs to.
        component: String,
        /// Explanation of the problem.
        message: String,
    },
    /// A TOML file could not be parsed.
    #[error("invalid TOML in {path}: {source}")]
    TomlRead {
        /// Path that could not be parsed.
        path: PathBuf,
        /// Parser error.
        #[source]
        source: toml::de::Error,
    },
    /// A TOML document could not be serialised.
    #[error("failed to encode TOML: {0}")]
    TomlWrite(#[from] toml::ser::Error),
    /// A JSON document could not be parsed or serialised.
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// A catalog or lock path escapes the repository.
    #[error("unsafe path: {path}")]
    UnsafePath {
        /// The offending path.
        path: String,
    },
    /// A component-level operation failed.
    #[error("component {component}: {message}")]
    Component {
        /// Component name.
        component: String,
        /// Explanation of the problem.
        message: String,
    },
    /// The updater refused a change that needs human approval.
    #[error("refused {component}: {message}")]
    Refused {
        /// Component name.
        component: String,
        /// Explanation of what was refused.
        message: String,
    },
    /// A content assertion did not hold.
    #[error("assertion failed for {component}: {message}")]
    Assertion {
        /// Component name.
        component: String,
        /// Explanation of the problem.
        message: String,
    },
    /// A version string is not valid semver.
    #[error("version {version} is not valid semver: {source}")]
    Version {
        /// The offending version.
        version: String,
        /// Parser error.
        #[source]
        source: semver::Error,
    },
    /// A release does not contain the configured asset.
    #[error("release {tag} has no asset named {asset}")]
    MissingAsset {
        /// Release tag.
        tag: String,
        /// Expected asset name.
        asset: String,
    },
    /// A base64 payload could not be decoded.
    #[error("invalid base64 in {context}: {message}")]
    Base64 {
        /// What was being decoded.
        context: String,
        /// Explanation of the problem.
        message: String,
    },
    /// An I/O operation failed without a more specific context.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl miette::Diagnostic for CoreError {}
