//! End-to-end suite orchestration.
//!
//! A run creates a kind cluster, installs Argo CD, renders every selected app
//! into a temporary Helm chart repository, creates the namespaces, projects and
//! Applications directly, waits for each Application in dependency order, runs
//! the generic post-sync checks, and writes diagnostics when something fails.
//!
//! The root module re-exports the options, report and error types and
//! [`run_suite`], which lives in `suite`. Those types live in `options`, `report`
//! and `error`; environment setup, rendering, resource application and per-app
//! execution live in their own stage leaves alongside the waits, cold-start
//! preparation and failure diagnostics.

mod app;
mod apply;
mod cold_start;
mod environment;
mod error;
mod failure;
mod options;
mod render;
mod report;
mod suite;
mod wait;

#[cfg(test)]
pub(crate) mod testing;

pub use error::RunError;
pub use options::{ClusterMode, RunOptions};
pub use report::{AppRunResult, RunReport};
pub use suite::run_suite;
