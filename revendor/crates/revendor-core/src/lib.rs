//! Domain model and planning logic for `revendor`.
//!
//! This crate is deliberately free of network access. It loads the catalog and
//! locks, renders file paths, selects the next allowed release, builds a
//! [`ChangeSet`], applies it to a worktree, and verifies committed state.

pub mod catalog;
pub mod changeset;
pub mod check;
pub mod digest;
pub mod duration;
pub mod error;
pub mod lock;
pub mod markdown;
pub mod path;
pub mod release;
pub mod summary;
pub mod template;
pub mod version;

pub use catalog::{
    Catalog, CatalogError, Component, ComponentError, Edit, Group, Preflight, RepositoryId,
    RepositoryIdError, Settings, Source, SourcePlatform, SourcePlatformError,
};
pub use changeset::{ChangeSet, ChangeSetError, EditChange, FileChange, Unit, UnitKind, Update};
pub use check::CheckIssue;
pub use duration::DurationError;
pub use error::{CoreError, Result};
pub use lock::{DigestKind, Lock, LockError, LockFileIssue};
pub use release::{AssetInfo, CommitInfo, PullInfo, ReleaseInfo, ReleaseNote};
pub use summary::Summary;
pub use version::Breaking;
