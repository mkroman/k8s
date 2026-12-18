//! Errors raised while validating a dependency lock.

use thiserror::Error;

/// Errors raised while validating a dependency lock.
#[derive(Debug, Error)]
#[must_use]
pub enum DependencyLockError {
    /// The lock uses an unsupported schema version.
    #[error(
        "invalid dependency lock for {dependency}: unsupported format {format}, expected {expected}"
    )]
    Format {
        /// The dependency the lock belongs to.
        dependency: String,
        /// Format found in the lock.
        format: u32,
        /// Format this tool writes.
        expected: u32,
    },
    /// The lock belongs to a different dependency.
    #[error("invalid dependency lock for {dependency}: lock names dependency {name:?}")]
    WrongDependency {
        /// The dependency the lock was loaded for.
        dependency: String,
        /// The dependency named inside the lock.
        name: String,
    },
    /// The dependency name is not a valid ID.
    #[error(
        "invalid dependency lock for {dependency}: dependency name {name:?} must contain only ASCII letters, digits and hyphens"
    )]
    InvalidName {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The offending name.
        name: String,
    },
    /// A required string field is empty.
    #[error("invalid dependency lock for {dependency}: {field} must not be empty")]
    EmptyField {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The offending field name.
        field: &'static str,
    },
    /// The declaration recipe hash is not `sha256:<hex>`.
    #[error(
        "invalid dependency lock for {dependency}: recipe_hash {recipe_hash:?} is not sha256:<64 lowercase hex>"
    )]
    InvalidRecipeHash {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The offending recipe hash.
        recipe_hash: String,
    },
    /// An artifact digest is not `sha256:<hex>`.
    #[error(
        "invalid dependency lock for {dependency}: artifact {artifact:?} digest {digest:?} is not sha256:<64 lowercase hex>"
    )]
    InvalidDigest {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The offending artifact name.
        artifact: String,
        /// The offending digest.
        digest: String,
    },
    /// Two artifacts share the same lock-local name.
    #[error("invalid dependency lock for {dependency}: duplicate artifact {artifact:?}")]
    DuplicateArtifact {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The duplicated artifact name.
        artifact: String,
    },
    /// An occurrence refers to an artifact that is not in the lock.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} refers to unknown artifact {artifact:?}"
    )]
    UnknownArtifact {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
        /// The unknown artifact name.
        artifact: String,
    },
    /// An occurrence file path escapes the repository or is malformed.
    #[error(
        "invalid dependency lock for {dependency}: occurrence file {file:?} must be a normalized repository-relative path"
    )]
    InvalidOccurrenceFile {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The offending occurrence file.
        file: String,
    },
    /// An occurrence adapter ID is not dotted lowercase kebab segments.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} adapter {adapter:?} must be at least two dotted lowercase kebab segments (at most 96 characters, no leading, trailing, or double hyphens)"
    )]
    InvalidAdapter {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
        /// The offending adapter ID.
        adapter: String,
    },
    /// An occurrence records adapter version zero.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} adapter_version must be greater than zero"
    )]
    InvalidAdapterVersion {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
    },
    /// An occurrence representation and pin policy combination is invalid.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} has invalid representation or pin policy: {reason}"
    )]
    InvalidRepresentationPin {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
        /// Why the representation or pin policy is invalid.
        reason: &'static str,
    },
    /// An occurrence locator is malformed.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} has invalid locator: {reason}"
    )]
    InvalidLocator {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
        /// Why the locator is invalid.
        reason: &'static str,
    },
    /// Two occurrences share the same file and semantic location.
    #[error("invalid dependency lock for {dependency}: duplicate occurrence locator in {file}")]
    DuplicateOccurrence {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the duplicate occurrence.
        file: String,
    },
    /// An occurrence's observed value is malformed.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} has invalid observed value: {reason}"
    )]
    InvalidObserved {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
        /// Why the observed value is invalid.
        reason: &'static str,
    },
    /// A recorded proof is malformed.
    #[error("invalid dependency lock for {dependency}: proof {index} is invalid: {reason}")]
    InvalidProof {
        /// The dependency the lock belongs to.
        dependency: String,
        /// Zero-based proof index.
        index: usize,
        /// Why the proof is invalid.
        reason: &'static str,
    },
}
