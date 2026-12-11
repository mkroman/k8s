//! Vendor-neutral upstream identities, caching and source clients for
//! `revendor`.
//!
//! The cache stores immutable upstream objects and short-lived per-process
//! snapshots. Cache keys are platform-qualified domain identities rather than
//! URLs, so a GitHub client, a future GitLab client and a future OCI client
//! can share the same cache without leaking vendor-specific URLs into it.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod cache;
mod disk;
mod error;
mod key;
mod object;
mod policy;
mod source;
mod store;

pub use cache::{CacheHandle, CacheLimits, ImmutableCache};
pub use disk::DiskStore;
pub use error::{CacheError, CacheStoreError, SourceError};
pub use key::{CACHE_KEY_VERSION, CacheKey, ContentDigest, ObjectId};
pub use object::CachedObject;
pub use policy::CachePolicy;
pub use source::{SourceClient, SourceRegistry};
pub use store::{CacheStore, MemoryStore};
