//! Validation errors for the semantic types.

use thiserror::Error;

/// An error produced while constructing a semantic name or value.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {kind} {value:?}: {reason}")]
pub struct ValueError {
    /// The kind of value that was rejected, for example `app name`.
    pub kind: &'static str,
    /// The rejected value.
    pub value: String,
    /// A short explanation of the validation rule that failed.
    pub reason: &'static str,
}

impl ValueError {
    #[must_use]
    pub(crate) fn new(kind: &'static str, value: &str, reason: &'static str) -> Self {
        Self {
            kind,
            value: value.to_owned(),
            reason,
        }
    }
}
