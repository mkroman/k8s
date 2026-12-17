//! The per-component lock file.
//!
//! The root re-exports the public lock schema and issue types. The `model`
//! submodule owns the lock schema, loading, canonical serialisation and
//! validation; local-file verification against the locked invariants lives in
//! the `verify` submodule.

mod model;
mod verify;

pub use model::{DigestKind, LOCK_FORMAT, Lock, LockError};
pub use verify::LockFileIssue;
