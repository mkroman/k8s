//! OpenTelemetry and `tracing` initialisation.
//!
//! Astrarium emits one trace per run. The root span follows the OpenTelemetry
//! CI/CD semantic conventions (`cicd.pipeline.*`); app and phase spans carry
//! `astrarium.*` attributes. Span names are deliberately low-cardinality.
//!
//! The helpers in this module only accept bounded names and run IDs. Callers
//! must never pass command arguments, kubeconfigs, YAML, Secret values or raw
//! error messages: all of those belong in diagnostics, not trace attributes.
//!
//! The implementation is split into submodules: `init` owns subscriber and
//! exporter setup, `options` owns options, errors and run identifiers,
//! `outcome` owns the result and error values, `span` owns the span helpers and
//! `trace_file` owns the OTLP JSON exporter, with pure OTLP JSON encoding in
//! `trace_file::encode`. Everything public is re-exported here, so callers keep
//! using the `astrarium_observability::telemetry` paths.
//!
//! Subscriber setup, the OTLP exporter and the trace file are behind the
//! default `otel` feature. Without it, the outcome and span helpers still
//! compile so `astrarium-runtime` can record task results without pulling in
//! the OpenTelemetry stack; error spans then carry the `error.type` attribute
//! but no OpenTelemetry status.

mod options;
mod outcome;
mod span;

#[cfg(feature = "otel")]
mod init;
#[cfg(feature = "otel")]
mod trace_file;

#[cfg(feature = "otel")]
pub use init::{TelemetryGuard, init};
pub use options::{TelemetryError, TelemetryOptions, new_run_id};
pub use outcome::{ErrorType, RunResult};
pub use span::{RunSpan, record_task_error, record_task_result, task_span};
