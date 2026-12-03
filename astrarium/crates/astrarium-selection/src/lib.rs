//! Git-backed change selection for Astrarium.
//!
//! This crate resolves a suite [`Plan`](astrarium_suite::plan::Plan) from the
//! current Git change set. The diff is computed entirely with `gix`: discover
//! the repository, resolve the revisions, find a merge base, and diff the two
//! trees. No `git` executable is invoked. The pure plan model lives in
//! `astrarium-suite`.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod selection;

pub use selection::{SelectionError, select, select_blocking};
