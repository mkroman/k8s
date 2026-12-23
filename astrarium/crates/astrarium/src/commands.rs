//! Command implementations.
//!
//! The root declares the command modules and re-exports command dispatch and
//! the shared CLI argument helpers from `dispatch`.

pub(crate) mod changes;
pub(crate) mod cluster;
pub(crate) mod doctor;
pub(crate) mod manifest;
pub(crate) mod plan;
pub(crate) mod render;
pub(crate) mod run;
pub(crate) mod suite;
pub(crate) mod upgrade;

mod dispatch;
mod telemetry;

pub(crate) use dispatch::dispatch;
pub(crate) use dispatch::{app_names, require_manifest};
