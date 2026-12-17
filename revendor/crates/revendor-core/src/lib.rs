//! Domain model and planning logic for `revendor`.
//!
//! This crate is deliberately free of network access. It loads the catalog and
//! locks, renders file paths, selects the next allowed release, builds a
//! [`ChangeSet`], applies it to a worktree, and verifies committed state.

pub mod catalog;
pub mod changeset;
pub mod check;
pub mod dependency_lock;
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
    Catalog, CatalogError, Component, ComponentError, Declaration, DependencyBump,
    DependencySettings, DependencySource, Edit, Group, Managers, Preflight, ProofConfig,
    RepositoryId, RepositoryIdError, Settings, Source, SourcePlatform, SourcePlatformError,
};
pub use changeset::{ChangeSet, ChangeSetError, FileChange, Unit, UnitKind, Update};
pub use check::CheckIssue;
pub use dependency_lock::{
    DEPENDENCY_LOCK_FORMAT, DependencyArtifactLock, DependencyLock, DependencyLockError,
    DependencyOccurrenceLock, DependencyProofLock, OccurrenceLocator, OccurrenceValue, PinPolicy,
    Representation, WorkflowEnvLayout, WorkflowScope,
};
pub use duration::DurationError;
pub use error::{CoreError, Result};
pub use lock::{DigestKind, Lock, LockError, LockFileIssue};
pub use release::{AssetInfo, CommitInfo, PullInfo, ReleaseInfo, ReleaseNote};
pub use summary::Summary;
pub use version::Breaking;
