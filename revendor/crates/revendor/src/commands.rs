//! Command dispatch.
//!
//! The root re-exports the command entry point; each leaf owns one command or
//! concern:
//!
//! - `adopt` records the current vendored file in a lock.
//! - `apply` applies a change set to the worktree.
//! - `changeset` reads and writes change set documents at the CLI boundary.
//! - `check` checks the catalog, locks, files, references and owned globs offline.
//! - `discover` discovers live dependency candidates.
//! - `explain` explains one discovered live dependency.
//! - `live` renders human-readable live dependency discovery and explanation.
//! - `outdated` reports upstream versions and whether an update is available.
//! - `plan` shares planning helpers across commands.
//! - `publish` publishes a change set as a branch and pull request.
//! - `run` dispatches parsed commands to their implementations.
//! - `summary` prints human-readable change set summaries.
//! - `update` plans, applies and validates an update.
//! - `validate` runs catalog validation tasks.
//! - `verify` re-downloads locked artifacts and proves the recorded digests.

mod adopt;
mod apply;
mod changeset;
mod check;
mod discover;
mod explain;
mod live;
mod outdated;
mod plan;
mod publish;
mod run;
mod summary;
mod update;
mod validate;
mod verify;

pub(crate) use run::run;
