//! Process execution, credential redaction and host discovery for Astrarium.
//!
//! This crate owns the external toolchain boundary: the [`command`] module runs
//! `helm`, `kustomize` and `kind`, [`redact`] keeps credentials out of logs and
//! diagnostics, and [`host`] resolves the address Astrarium advertises. Chart
//! rendering and the local chart repository live in `astrarium-render`; the
//! domain model and the shared [`BoxFuture`] alias live in `astrarium-suite`.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod command;
pub mod host;
pub mod redact;

pub use astrarium_suite::BoxFuture;
pub use command::{
    CommandError, CommandOutput, CommandRunner, CommandSpec, RealCommandRunner, Tool,
};
