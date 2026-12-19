//! Errors raised by lossless YAML location and scalar editing.

use thiserror::Error;

/// Errors raised by the lossless YAML locator.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[must_use]
pub enum YamlError {
    /// A concrete-syntax parse error.
    #[error("line {line}, column {column}: {message}")]
    Parse {
        /// 1-based line number.
        line: usize,
        /// 1-based column number.
        column: usize,
        /// Description of the invalid or unsupported syntax.
        message: String,
    },
    /// A mapping key was missing.
    #[error("path {path}: missing key {segment:?}")]
    MissingKey {
        /// Requested path.
        path: String,
        /// Missing segment.
        segment: String,
    },
    /// A node had the wrong shape for the requested operation.
    #[error("path {path}: expected {expected}, found {actual}")]
    UnexpectedType {
        /// Requested path.
        path: String,
        /// Expected shape.
        expected: &'static str,
        /// Actual shape.
        actual: &'static str,
    },
    /// Flow-style YAML is not supported for this operation.
    #[error("path {path}: flow-style YAML is unsupported here")]
    UnsupportedFlow {
        /// Requested path.
        path: String,
    },
    /// Anchors, aliases, or merge keys make the target ambiguous.
    #[error("path {path}: anchors, aliases, or merge keys are unsupported here ({detail})")]
    AmbiguousYaml {
        /// Requested path.
        path: String,
        /// Description of the ambiguous construct.
        detail: String,
    },
    /// A scalar replacement was not safe or lost the existing style.
    #[error("path {path}: {message}")]
    Scalar {
        /// Requested path or scalar locator.
        path: String,
        /// Why the replacement was rejected.
        message: String,
    },
    /// A block scalar span could not be mapped.
    #[error("path {path}: {message}")]
    BlockScalar {
        /// Requested path or block locator.
        path: String,
        /// Why the mapping failed.
        message: String,
    },
    /// A post-edit scalar value did not match the expected value.
    #[error("path {path}: expected scalar value {expected:?}, found {actual:?}")]
    ValueMismatch {
        /// Requested path.
        path: String,
        /// Expected decoded scalar value.
        expected: String,
        /// Actual decoded scalar value.
        actual: String,
    },
}
