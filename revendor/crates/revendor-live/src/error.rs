//! Structured diagnostics for live-file adapters.

use thiserror::Error;

/// A fail-closed edit diagnostic.
///
/// Every adapter error names the file, the YAML locator or source location,
/// what shape was expected, and the value or syntax that was actually observed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{file}: {locator}: expected {expected}, found {actual}")]
pub struct LiveError {
    /// Repository-relative path of the file being edited.
    pub file: String,
    /// YAML mapping path, annotation path, line, or other locator.
    pub locator: String,
    /// What the adapter required at the locator.
    pub expected: String,
    /// What was actually present.
    pub actual: String,
}

impl LiveError {
    /// Builds a diagnostic from its four required fields.
    #[must_use]
    pub fn new(
        file: impl Into<String>,
        locator: impl Into<String>,
        expected: impl Into<String>,
        actual: impl Into<String>,
    ) -> Self {
        Self {
            file: file.into(),
            locator: locator.into(),
            expected: expected.into(),
            actual: actual.into(),
        }
    }
}

/// Result alias used by live adapters.
pub type Result<T> = std::result::Result<T, LiveError>;
