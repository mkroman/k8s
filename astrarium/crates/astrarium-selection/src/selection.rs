//! Git-backed change selection.
//!
//! This module owns the public entry points ([`select`] and
//! [`select_blocking`]), [`SelectionError`], and the high-level change
//! selection orchestration in `select`. Git history access lives in the private
//! `git` submodule: repository discovery, revision resolution, merge-base
//! selection and tree diffing, all computed with `gix` without invoking a `git`
//! executable. Pure path-to-app matching lives in the private `paths`
//! submodule.

mod catalog;
mod git;
mod paths;
mod select;
#[cfg(test)]
mod tests;

pub use select::{SelectionError, select, select_blocking};
