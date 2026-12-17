//! Telemetry options, errors and run identifiers.
//!
//! [`TelemetryOptions`] carries the settings that do not come from the
//! manifest. [`new_run_id`] fills its `run_id` field with a process-unique
//! identifier.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use jiff::Timestamp;
#[cfg(feature = "otel")]
use opentelemetry_otlp::ExporterBuildError;
use thiserror::Error;

/// Options that are not part of the manifest.
#[derive(Clone, Debug)]
pub struct TelemetryOptions {
    /// Emit JSON logs.
    pub json: bool,
    /// The unique run ID.
    pub run_id: String,
    /// The repository URL, when known.
    pub repository: Option<String>,
    /// The current Git revision, when known.
    pub revision: Option<String>,
    /// Write an OTLP JSON trace file that Jaeger UI can open.
    pub trace_file: Option<PathBuf>,
}

impl Default for TelemetryOptions {
    fn default() -> Self {
        Self {
            json: false,
            run_id: new_run_id(),
            repository: None,
            revision: None,
            trace_file: None,
        }
    }
}

/// An error while initialising or shutting down telemetry.
#[derive(Debug, Error)]
#[must_use]
pub enum TelemetryError {
    /// The OTLP exporter could not be built.
    #[cfg(feature = "otel")]
    #[error("failed to build OTLP span exporter: {0}")]
    Exporter(#[from] ExporterBuildError),
    /// The tracing subscriber was already initialised.
    #[error("failed to install tracing subscriber: {0}")]
    Subscriber(String),
    /// Flushing spans failed.
    #[error("failed to shut down the tracer provider: {0}")]
    Shutdown(String),
}

/// Generates a process-unique run ID without an extra random-number dependency.
///
/// The ID combines the current millisecond timestamp, a process-local sequence
/// number and the process ID.
#[must_use]
pub fn new_run_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let timestamp = Timestamp::now();
    let millis = timestamp.as_millisecond();
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{millis}-{sequence}-{}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_ids_are_unique_within_a_process() {
        let first = new_run_id();
        let second = new_run_id();
        assert_ne!(first, second);
        assert!(first.contains('-'));
        assert!(first.ends_with(&std::process::id().to_string()));
    }
}
