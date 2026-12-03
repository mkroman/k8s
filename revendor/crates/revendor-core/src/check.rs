//! Offline consistency checks between the catalog, locks, and worktree.
//!
//! The root re-exports the public surface; each leaf owns one concern:
//!
//! - `run` scans the lock directory and matches locks to catalog components.
//! - `component` checks one component's lock, file, source, references, edits
//!   and owned globs.
//! - `edit` checks the inline version pins in hand-written files.
//! - `files` expands the owned globs against the worktree.
//! - `issue` holds the problem type the checks report.

mod component;
mod edit;
mod files;
mod issue;
mod run;

pub use issue::CheckIssue;
pub use run::check;
