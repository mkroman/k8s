//! Offline repository validation for the home-lab Kubernetes `GitOps` repository.
//!
//! The crate exposes the validation stages and report model so integration
//! tests can exercise them directly. The binary is a thin `clap` and `miette`
//! wrapper around [`check`] and [`schema`].
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

pub mod catalog;
pub mod check;
pub mod cli;
mod command;
pub mod helm;
pub mod kustomize;
pub mod report;
pub mod schema;
pub mod worktree;
pub mod yaml;
