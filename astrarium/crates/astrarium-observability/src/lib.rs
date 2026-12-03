//! Diagnostics and telemetry for Astrarium, a test orchestrator for Kubernetes
//! GitOps.
//!
//! The `diagnostics` module owns failure diagnostics: it collects
//! Kubernetes state through the `astrarium-kube` API, redacts Secrets, writes
//! `diagnostics.json` and `summary.md`, and emits GitHub Actions annotations.
//! The `telemetry` module owns OpenTelemetry and `tracing` initialisation, the
//! run and task span helpers and the OTLP JSON trace-file exporter.
//!
//! Keeping both out of `astrarium-runtime` means the orchestration crate does
//! not compile the OpenTelemetry and `tracing-subscriber` stack, so
//! observability changes do not rebuild run and upgrade. The `otel` feature,
//! enabled by default, owns the exporter and subscriber; `astrarium-runtime`
//! depends on this crate without it and uses only the outcome and span
//! helpers.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod diagnostics;
pub mod telemetry;
