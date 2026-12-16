//! External command execution.
//!
//! Astrarium is deliberately restricted to `helm`, `kustomize` and `kind`.
//! Everything else — Git, Kubernetes API access and HTTP — goes through Rust
//! libraries. [`Tool`] identifies the external tool and supplies its default
//! program name. A manifest may configure an executable path for a tool (for
//! example `/usr/local/bin/helm`), so [`CommandSpec::with_program`]
//! deliberately accepts that path instead of the default name.
//!
//! Command specifications live in `spec`, failures in `error`, and process
//! execution in `runner`. The public items are re-exported here.

mod error;
mod runner;
mod spec;

pub use error::CommandError;
pub use runner::{CommandRunner, RealCommandRunner};
pub use spec::{CommandOutput, CommandSpec, Tool};
