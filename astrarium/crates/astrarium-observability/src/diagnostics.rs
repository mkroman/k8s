//! Failure diagnostics.
//!
//! Diagnostics are written as `diagnostics.json` and `summary.md`. Secret
//! values and credential-shaped environment variables are removed before
//! anything is written or appended to a CI step summary.
//!
//! The root module re-exports the report model, collector and
//! [`DiagnosticsError`]. Collection lives in `collector`, the error type in
//! `error`, the report model in `report`, redaction in `redact`, Markdown
//! rendering in `render`, GitHub Actions output in `ci` and file IO in
//! `write`.

mod ci;
mod collector;
mod error;
mod redact;
mod render;
mod report;
mod write;

pub use collector::DiagnosticsCollector;
pub use error::DiagnosticsError;
pub use report::{
    AppDiagnostics, AppRequest, ArgoCdDiagnostics, ContainerDiagnostic, DiagnosticsReport,
    DiagnosticsRequest, EventDiagnostic, PodDiagnostic, ResourceDiagnostic,
};
