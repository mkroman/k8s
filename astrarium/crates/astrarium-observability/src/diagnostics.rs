//! Failure diagnostics.
//!
//! Diagnostics are written as `diagnostics.json` and `summary.md`. Secret
//! values and credential-shaped environment variables are removed before
//! anything is written or appended to a CI step summary.
//!
//! The root module owns [`DiagnosticsError`] and re-exports the report model
//! and collector. Collection lives in `collector`, the report model in
//! `report`, redaction in `redact`, Markdown rendering in `render`, GitHub
//! Actions output in `ci` and file IO in `write`.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

mod ci;
mod collector;
mod redact;
mod render;
mod report;
mod write;

pub use collector::DiagnosticsCollector;
pub use report::{
    AppDiagnostics, AppRequest, ArgoCdDiagnostics, ContainerDiagnostic, DiagnosticsReport,
    DiagnosticsRequest, EventDiagnostic, PodDiagnostic, ResourceDiagnostic,
};

/// An error writing diagnostics.
#[derive(Debug, Error)]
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
    Serialize(#[from] serde_json::Error),
}
