//! On-disk cache entry layout, metadata validation and eviction.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::Timestamp;
use revendor_core::digest;
use serde::{Deserialize, Serialize};

use super::store::{self, BODY_FILE, FORMAT_VERSION, LOCKS_DIR, META_FILE};
use crate::error::CacheStoreError;
use crate::key::{CACHE_KEY_VERSION, CacheKey, ContentDigest};
use crate::object::CachedObject;

/// The integrity metadata stored next to a cached body.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EntryMetadata {
    /// Version of the on-disk entry format.
    pub(super) format: u16,
    /// The key the entry was written for.
    pub(super) key: CacheKey,
    /// The SHA-256 digest of the body as `algorithm:hex`.
    pub(super) digest: String,
    /// The body length in bytes.
    pub(super) size: u64,
    /// The upstream media type, when it was recorded.
    pub(super) media_type: Option<String>,
    /// When the object entered the cache.
    pub(super) fetched_at: Timestamp,
}

/// The content-derived directory name of one cache entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EntryName(String);

impl EntryName {
    /// Returns the entry directory below `entries`.
    #[must_use]
    pub(super) fn directory(&self, entries: &Path) -> PathBuf {
        entries.join(&self.0)
    }

    /// Returns the lock file for this entry below `entries`.
    #[must_use]
    pub(super) fn lock_file(&self, entries: &Path) -> PathBuf {
        entries.join(LOCKS_DIR).join(format!("{}.lock", self.0))
    }
}

/// Hashes a key's canonical JSON encoding into its entry directory name.
pub(super) fn entry_name(key: &CacheKey) -> Result<EntryName, CacheStoreError> {
    let canonical = serde_json::to_vec(key)?;
    Ok(EntryName(digest::sha256_hex(&canonical)))
}

/// Returns whether `path` is an entry directory, an absent entry, or neither.
pub(super) fn entry_directory_exists(path: &Path) -> Result<bool, CacheStoreError> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(store::corrupt(path, "the entry path is not a directory")),
        Err(source) if source.kind() == ErrorKind::NotFound => Ok(false),
        Err(source) => Err(store::io_error(path, source)),
    }
}

/// Reads one entry while the caller holds its shared lock.
pub(super) fn read_locked(
    key: &CacheKey,
    entry: &Path,
) -> Result<Option<CachedObject>, CacheStoreError> {
    if !entry_directory_exists(entry)? {
        return Ok(None);
    }
    let meta_path = entry.join(META_FILE);
    let meta_bytes = read_required(&meta_path, "the metadata file is missing")?;
    let metadata: EntryMetadata = serde_json::from_slice(&meta_bytes)
        .map_err(|error| store::corrupt(&meta_path, format!("invalid metadata: {error}")))?;
    if metadata.format != FORMAT_VERSION {
        return Err(store::corrupt(
            &meta_path,
            format!(
                "unsupported entry format {}, expected {FORMAT_VERSION}",
                metadata.format
            ),
        ));
    }
    if metadata.key.version() != CACHE_KEY_VERSION {
        return Err(store::corrupt(
            &meta_path,
            format!(
                "unsupported cache key version {}, expected {CACHE_KEY_VERSION}",
                metadata.key.version()
            ),
        ));
    }
    if metadata.key != *key {
        return Err(store::corrupt(
            &meta_path,
            "metadata key does not match the requested key",
        ));
    }
    let body_path = entry.join(BODY_FILE);
    let bytes = read_required(&body_path, "the body file is missing")?;
    if bytes.len() as u64 != metadata.size {
        return Err(store::corrupt(
            &body_path,
            format!(
                "body is {} bytes, metadata records {}",
                bytes.len(),
                metadata.size
            ),
        ));
    }
    let digest = ContentDigest::sha256(&bytes);
    if digest.as_str() != metadata.digest {
        evict(entry);
        return Err(CacheStoreError::DigestMismatch {
            path: body_path,
            expected: metadata.digest,
            actual: digest.to_string(),
        });
    }
    Ok(Some(CachedObject {
        bytes: Arc::from(bytes),
        digest,
        media_type: metadata.media_type,
        fetched_at: metadata.fetched_at,
    }))
}

/// Reads a file that must exist for a complete entry.
fn read_required(path: &Path, missing: &str) -> Result<Vec<u8>, CacheStoreError> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(source) if source.kind() == ErrorKind::NotFound => Err(store::corrupt(path, missing)),
        Err(source) => Err(store::io_error(path, source)),
    }
}

/// Removes an entry whose body does not match its metadata.
fn evict(entry: &Path) {
    if let Err(error) = fs::remove_dir_all(entry) {
        tracing::warn!(
            %error,
            path = %entry.display(),
            "failed to evict a corrupt cache entry"
        );
    }
}
