//! OTLP JSON trace file exporter.
//!
//! Jaeger UI (and other OTLP-aware viewers) can load a JSON file containing
//! `resourceSpans`. Astrarium writes the same data it sends over OTLP, so the
//! file is also useful for offline inspection and for attaching to a CI run.
//!
//! Spans are buffered in memory and the file is written once, when the tracer
//! provider shuts down. Periodic flushes only append to the buffer; they never
//! rewrite the growing file.
//!
//! The exporter lives in `exporter`; the OTLP JSON document is produced by the
//! pure encoder in `encode`.

mod encode;
mod exporter;

pub(crate) use exporter::TraceFileExporter;
