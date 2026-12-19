//! Change planning, application, and the generated pull request body.
//!
//! The root re-exports the public change-set API; each leaf owns one concern:
//!
//! - `model` holds the change-set and unit data model.
//! - `build` assembles change sets from repository state and artifacts.
//! - `apply` writes and deletes files in crash-safe order.
//! - `pr` renders the pull request body.
//! - `release_notes` prepares sanitized release notes.
//! - `error` holds the change-set error type.

mod apply;
mod build;
mod error;
mod model;
mod pr;
mod release_notes;

pub use apply::apply;
pub use build::{BuildOptions, UpdateSpec, Upstream, build, build_unit};
pub use error::ChangeSetError;
pub use model::{CHANGESET_FORMAT, ChangeSet, FileChange, Unit, UnitKind, Update, target_marker};
pub use pr::PR_BODY_LIMIT;
pub use release_notes::{PreparedReleaseNote, prepare_release_note_body};
