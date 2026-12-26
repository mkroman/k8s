//! The disk cache store, layout constants and entry I/O helpers.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use tempfile::{Builder, NamedTempFile};

use super::entry::{self, EntryMetadata};
use super::lock;
use crate::error::CacheStoreError;
use crate::key::CacheKey;
use crate::object::CachedObject;
use crate::store::CacheStore;

/// Version of the on-disk entry format recorded in `meta.json`.
pub(super) const FORMAT_VERSION: u16 = 1;

/// Directory below the store root holding format-1 entries.
pub(super) const ENTRIES_DIR: &str = "v1";

/// Directory below [`ENTRIES_DIR`] holding per-key lock files.
pub(super) const LOCKS_DIR: &str = ".locks";

/// Name of the metadata file inside an entry directory.
pub(super) const META_FILE: &str = "meta.json";

/// Name of the body file inside an entry directory.
pub(super) const BODY_FILE: &str = "body";

/// A persistent cache backend that stores entries in a directory tree.
///
/// [`DiskStore::try_new`] creates the `<root>/v1` entry tree and its per-key
/// lock directory. Entries are never rewritten in place: a write stages
/// temporary files in the entry directory and renames them, with the metadata
/// renamed last, so a crash cannot expose a partially written body as a
/// complete entry.
#[derive(Debug, Clone)]
pub struct DiskStore {
    root: PathBuf,
}

impl DiskStore {
    /// Creates a disk store rooted at `root`, creating the cache directory
    /// tree.
    ///
    /// # Errors
    ///
    /// Returns [`CacheStoreError::Io`] when the directory tree cannot be
    /// created.
    pub fn try_new(root: impl Into<PathBuf>) -> Result<Self, CacheStoreError> {
        let root: PathBuf = root.into();
        let entries = root.join(ENTRIES_DIR);
        for directory in [entries.clone(), entries.join(LOCKS_DIR)] {
            fs::create_dir_all(&directory).map_err(|source| io_error(&directory, source))?;
        }
        Ok(Self { root })
    }

    /// Creates a disk store, kept for backwards compatibility.
    ///
    /// Prefer [`DiskStore::try_new`].
    ///
    /// # Errors
    ///
    /// Returns [`CacheStoreError::Io`] when the directory tree cannot be
    /// created.
    #[deprecated(since = "0.2.6", note = "use DiskStore::try_new instead")]
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, CacheStoreError> {
        Self::try_new(root)
    }

    /// Returns the cache root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the directory that holds every entry.
    fn entries_dir(&self) -> PathBuf {
        self.root.join(ENTRIES_DIR)
    }

    /// Reads one entry, treating a missing entry directory as a cache miss.
    fn read(&self, key: &CacheKey) -> Result<Option<CachedObject>, CacheStoreError> {
        let name = entry::entry_name(key)?;
        let entries = self.entries_dir();
        let entry = name.directory(&entries);
        if !entry::entry_directory_exists(&entry)? {
            return Ok(None);
        }
        let _lock = lock::lock_shared(&name.lock_file(&entries))?;
        entry::read_locked(key, &entry)
    }

    /// Writes one entry while holding its exclusive lock.
    fn write(&self, key: &CacheKey, object: &CachedObject) -> Result<(), CacheStoreError> {
        let name = entry::entry_name(key)?;
        let entries = self.entries_dir();
        let _lock = lock::lock_exclusive(&name.lock_file(&entries))?;
        let entry = name.directory(&entries);
        fs::create_dir_all(&entry).map_err(|source| io_error(&entry, source))?;
        let metadata = EntryMetadata {
            format: FORMAT_VERSION,
            key: key.clone(),
            digest: object.digest.as_str().to_owned(),
            size: object.len() as u64,
            media_type: object.media_type.clone(),
            fetched_at: object.fetched_at,
        };
        let meta_bytes = serde_json::to_vec(&metadata)?;
        let body_path = entry.join(BODY_FILE);
        let meta_path = entry.join(META_FILE);
        let body_temp = stage_temp(&entry, ".body-", object.bytes.as_ref(), &body_path)?;
        let meta_temp = stage_temp(&entry, ".meta-", &meta_bytes, &meta_path)?;
        if let Err(error) = body_temp.persist(&body_path) {
            return Err(io_error(&body_path, error.error));
        }
        if let Err(error) = meta_temp.persist(&meta_path) {
            // The persisted body belongs to this failed write. Drop it together
            // with any older metadata so readers see an absent entry rather
            // than a body that disagrees with its metadata.
            let _ = fs::remove_file(&body_path);
            let _ = fs::remove_file(&meta_path);
            return Err(io_error(&meta_path, error.error));
        }
        Ok(())
    }
}

#[async_trait]
impl CacheStore for DiskStore {
    async fn get(&self, key: &CacheKey) -> Result<Option<CachedObject>, CacheStoreError> {
        let store = self.clone();
        let key = key.clone();
        tokio::task::spawn_blocking(move || store.read(&key)).await?
    }

    async fn put(&self, key: &CacheKey, object: &CachedObject) -> Result<(), CacheStoreError> {
        let store = self.clone();
        let key = key.clone();
        let object = object.clone();
        tokio::task::spawn_blocking(move || store.write(&key, &object)).await?
    }
}

/// Creates a temporary file in `directory`, writes `bytes` to it, and returns
/// it ready to be persisted onto `target`.
fn stage_temp(
    directory: &Path,
    prefix: &str,
    bytes: &[u8],
    target: &Path,
) -> Result<NamedTempFile, CacheStoreError> {
    use std::io::Write as _;

    let mut builder = Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt as _;

        builder.permissions(Permissions::from_mode(0o666));
    }
    let mut temp = builder
        .tempfile_in(directory)
        .map_err(|source| io_error(target, source))?;
    temp.write_all(bytes)
        .map_err(|source| io_error(target, source))?;
    Ok(temp)
}

/// Builds a [`CacheStoreError::Io`] for `path`.
pub(super) fn io_error(path: &Path, source: io::Error) -> CacheStoreError {
    CacheStoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Builds a [`CacheStoreError::Corrupt`] for `path`.
pub(super) fn corrupt(path: &Path, reason: impl Into<String>) -> CacheStoreError {
    let reason: String = reason.into();
    CacheStoreError::Corrupt {
        path: path.to_path_buf(),
        reason,
    }
}
