//! A persistent on-disk cache backend.
//!
//! Entries live below `<root>/v1/<sha256(canonical-key-json)>/`, one directory
//! per [`CacheKey`], holding a `body` file and a `meta.json` file. The
//! directory name is the SHA-256 digest of the canonical serde JSON encoding
//! of the key, so the hash covers the key version, the source platform and the
//! object identity.
//!
//! Writes stage both files in temporary files in the entry directory and
//! persist them into place, with the metadata persisted last. A per-key lock
//! file serializes writers and keeps readers from observing a half-replaced
//! entry, so concurrent writers cannot leave a body that disagrees with its
//! metadata.
//!
//! The root re-exports [`DiskStore`]; the store implementation lives in
//! `store`, the entry layout, validation and eviction live in `entry`, and the
//! per-key lock helpers live in `lock`.

mod entry;
mod lock;
mod store;
#[cfg(test)]
mod tests;

pub use store::DiskStore;
