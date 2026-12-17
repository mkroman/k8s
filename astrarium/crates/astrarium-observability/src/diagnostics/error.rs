//! Diagnostics errors.

use std::io;
use std::path::PathBuf;

use serde_json::Error as JsonError;
use thiserror::Error;

/// An error writing diagnostics.
#[derive(Debug, Error)]
#[must_use]
pub enum DiagnosticsError {
    /// The output directory could not be created.
    #[error("failed to create diagnostics directory {path}: {source}")]
    Directory {
        /// The directory path.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// A diagnostics file could not be written.
    #[error("failed to write {path}: {source}")]
    Write {
        /// The file path.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The report could not be serialized.
    #[error("failed to serialize diagnostics: {0}")]
    Serialize(#[from] JsonError),
}
