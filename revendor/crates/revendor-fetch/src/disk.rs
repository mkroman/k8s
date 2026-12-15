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

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use jiff::Timestamp;
use revendor_core::digest::sha256_hex;
use serde::{Deserialize, Serialize};

use crate::error::CacheStoreError;
use crate::key::{CACHE_KEY_VERSION, CacheKey, ContentDigest};
use crate::object::CachedObject;
use crate::store::CacheStore;

/// Version of the on-disk entry format recorded in `meta.json`.
const FORMAT_VERSION: u16 = 1;

/// Directory below the store root holding format-1 entries.
const ENTRIES_DIR: &str = "v1";

/// Directory below [`ENTRIES_DIR`] holding per-key lock files.
const LOCKS_DIR: &str = ".locks";

/// Name of the metadata file inside an entry directory.
const META_FILE: &str = "meta.json";

/// Name of the body file inside an entry directory.
const BODY_FILE: &str = "body";

/// A persistent cache backend that stores entries in a directory tree.
///
/// [`DiskStore::new`] creates the `<root>/v1` entry tree and its per-key lock
/// directory. Entries are never rewritten in place: a write stages temporary
/// files in the entry directory and renames them, with the metadata renamed
/// last, so a crash cannot expose a partially written body as a complete
/// entry.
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
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, CacheStoreError> {
        let root = root.into();
        let entries = root.join(ENTRIES_DIR);
        for directory in [entries.clone(), entries.join(LOCKS_DIR)] {
            fs::create_dir_all(&directory).map_err(|source| io_error(&directory, source))?;
        }
        Ok(Self { root })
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
        let name = entry_name(key)?;
        let entries = self.entries_dir();
        let entry = name.directory(&entries);
        if !entry_directory_exists(&entry)? {
            return Ok(None);
        }
        let _lock = lock_shared(&name.lock_file(&entries))?;
        read_locked(key, &entry)
    }

    /// Writes one entry while holding its exclusive lock.
    fn write(&self, key: &CacheKey, object: &CachedObject) -> Result<(), CacheStoreError> {
        let name = entry_name(key)?;
        let entries = self.entries_dir();
        let _lock = lock_exclusive(&name.lock_file(&entries))?;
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

/// Reads one entry while the caller holds its shared lock.
fn read_locked(key: &CacheKey, entry: &Path) -> Result<Option<CachedObject>, CacheStoreError> {
    if !entry_directory_exists(entry)? {
        return Ok(None);
    }
    let meta_path = entry.join(META_FILE);
    let meta_bytes = read_required(&meta_path, "the metadata file is missing")?;
    let metadata: EntryMetadata = serde_json::from_slice(&meta_bytes)
        .map_err(|error| corrupt(&meta_path, format!("invalid metadata: {error}")))?;
    if metadata.format != FORMAT_VERSION {
        return Err(corrupt(
            &meta_path,
            format!(
                "unsupported entry format {}, expected {FORMAT_VERSION}",
                metadata.format
            ),
        ));
    }
    if metadata.key.version() != CACHE_KEY_VERSION {
        return Err(corrupt(
            &meta_path,
            format!(
                "unsupported cache key version {}, expected {CACHE_KEY_VERSION}",
                metadata.key.version()
            ),
        ));
    }
    if metadata.key != *key {
        return Err(corrupt(
            &meta_path,
            "metadata key does not match the requested key",
        ));
    }
    let body_path = entry.join(BODY_FILE);
    let bytes = read_required(&body_path, "the body file is missing")?;
    if bytes.len() as u64 != metadata.size {
        return Err(corrupt(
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

/// The integrity metadata stored next to a cached body.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryMetadata {
    /// Version of the on-disk entry format.
    format: u16,
    /// The key the entry was written for.
    key: CacheKey,
    /// The SHA-256 digest of the body as `algorithm:hex`.
    digest: String,
    /// The body length in bytes.
    size: u64,
    /// The upstream media type, when it was recorded.
    media_type: Option<String>,
    /// When the object entered the cache.
    fetched_at: Timestamp,
}

/// The content-derived directory name of one cache entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EntryName(String);

impl EntryName {
    /// Returns the entry directory below `entries`.
    fn directory(&self, entries: &Path) -> PathBuf {
        entries.join(&self.0)
    }

    /// Returns the lock file for this entry below `entries`.
    fn lock_file(&self, entries: &Path) -> PathBuf {
        entries.join(LOCKS_DIR).join(format!("{}.lock", self.0))
    }
}

/// Hashes a key's canonical JSON encoding into its entry directory name.
fn entry_name(key: &CacheKey) -> Result<EntryName, CacheStoreError> {
    let canonical = serde_json::to_vec(key)?;
    Ok(EntryName(sha256_hex(&canonical)))
}

/// Returns whether `path` is an entry directory, an absent entry, or neither.
fn entry_directory_exists(path: &Path) -> Result<bool, CacheStoreError> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(corrupt(path, "the entry path is not a directory")),
        Err(source) if source.kind() == ErrorKind::NotFound => Ok(false),
        Err(source) => Err(io_error(path, source)),
    }
}

/// Reads a file that must exist for a complete entry.
fn read_required(path: &Path, missing: &str) -> Result<Vec<u8>, CacheStoreError> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(source) if source.kind() == ErrorKind::NotFound => Err(corrupt(path, missing)),
        Err(source) => Err(io_error(path, source)),
    }
}

/// Creates a temporary file in `directory`, writes `bytes` to it, and returns
/// it ready to be persisted onto `target`.
fn stage_temp(
    directory: &Path,
    prefix: &str,
    bytes: &[u8],
    target: &Path,
) -> Result<tempfile::NamedTempFile, CacheStoreError> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut temp = builder
        .tempfile_in(directory)
        .map_err(|source| io_error(target, source))?;
    temp.write_all(bytes)
        .map_err(|source| io_error(target, source))?;
    Ok(temp)
}

/// Opens a per-key lock file, creating it when absent.
fn open_lock_file(path: &Path) -> Result<File, CacheStoreError> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|source| io_error(path, source))
}

/// Takes a shared per-key lock, released when the returned file is dropped.
fn lock_shared(path: &Path) -> Result<File, CacheStoreError> {
    let file = open_lock_file(path)?;
    file.lock_shared()
        .map_err(|source| io_error(path, source))?;
    Ok(file)
}

/// Takes an exclusive per-key lock, released when the returned file is dropped.
fn lock_exclusive(path: &Path) -> Result<File, CacheStoreError> {
    let file = open_lock_file(path)?;
    file.lock().map_err(|source| io_error(path, source))?;
    Ok(file)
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

/// Builds a [`CacheStoreError::Io`] for `path`.
fn io_error(path: &Path, source: std::io::Error) -> CacheStoreError {
    CacheStoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Builds a [`CacheStoreError::Corrupt`] for `path`.
fn corrupt(path: &Path, reason: impl Into<String>) -> CacheStoreError {
    CacheStoreError::Corrupt {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::ObjectId;
    use revendor_core::RepositoryId;
    use tempfile::TempDir;

    fn key_for(commit: &str) -> CacheKey {
        CacheKey::new(
            RepositoryId::github("owner/name").expect("repository"),
            ObjectId::Commit {
                commit: commit.to_owned(),
            },
        )
    }

    fn entry_path(store: &DiskStore, key: &CacheKey) -> PathBuf {
        let canonical = serde_json::to_vec(key).expect("canonical key");
        store.root().join(ENTRIES_DIR).join(sha256_hex(&canonical))
    }

    fn read_metadata(entry: &Path) -> EntryMetadata {
        let bytes = fs::read(entry.join(META_FILE)).expect("metadata");
        serde_json::from_slice(&bytes).expect("metadata json")
    }

    fn write_metadata(entry: &Path, metadata: &EntryMetadata) {
        let bytes = serde_json::to_vec(metadata).expect("metadata json");
        fs::write(entry.join(META_FILE), bytes).expect("metadata");
    }

    fn entry_file_names(entry: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(entry)
            .expect("entry directory")
            .map(|entry| {
                entry
                    .expect("directory entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn creates_the_cache_directory_tree() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let root = temp.path().join("cache");
        let store = DiskStore::new(&root)?;
        assert_eq!(store.root(), root.as_path());
        assert!(root.join(ENTRIES_DIR).is_dir());
        assert!(root.join(ENTRIES_DIR).join(LOCKS_DIR).is_dir());
        Ok(())
    }

    #[tokio::test]
    async fn round_trips_an_object() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("round-trip");
        let object = CachedObject::new(b"hello".to_vec(), Some("text/plain".to_owned()));
        store.put(&key, &object).await?;
        let stored = store.get(&key).await?.expect("stored object");
        assert_eq!(&*stored.bytes, b"hello");
        assert_eq!(stored.digest, object.digest);
        assert_eq!(stored.media_type.as_deref(), Some("text/plain"));
        assert_eq!(stored.fetched_at, object.fetched_at);
        Ok(())
    }

    #[tokio::test]
    async fn stores_entries_under_the_hashed_key() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("layout");
        let object = CachedObject::new(b"hello".to_vec(), Some("text/plain".to_owned()));
        store.put(&key, &object).await?;
        let entry = entry_path(&store, &key);
        assert!(entry.join(BODY_FILE).is_file());
        let metadata = read_metadata(&entry);
        assert_eq!(metadata.format, FORMAT_VERSION);
        assert_eq!(metadata.key, key);
        assert_eq!(metadata.digest, object.digest.as_str());
        assert_eq!(metadata.size, 5);
        assert_eq!(metadata.media_type.as_deref(), Some("text/plain"));
        assert_eq!(metadata.fetched_at, object.fetched_at);
        Ok(())
    }

    #[tokio::test]
    async fn misses_an_unknown_key() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("missing");
        assert!(store.get(&key).await?.is_none());
        assert!(!entry_path(&store, &key).exists());
        Ok(())
    }

    #[tokio::test]
    async fn reports_invalid_metadata() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("invalid-metadata");
        store
            .put(&key, &CachedObject::new(b"hello".to_vec(), None))
            .await?;
        fs::write(entry_path(&store, &key).join(META_FILE), b"{ not json")
            .expect("corrupt metadata");
        assert!(matches!(
            store.get(&key).await,
            Err(CacheStoreError::Corrupt { .. })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn reports_a_missing_metadata_file() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("missing-metadata");
        let entry = entry_path(&store, &key);
        fs::create_dir_all(&entry).expect("entry directory");
        fs::write(entry.join(BODY_FILE), b"orphan").expect("body");
        assert!(matches!(
            store.get(&key).await,
            Err(CacheStoreError::Corrupt { .. })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn reports_a_missing_body() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("missing-body");
        store
            .put(&key, &CachedObject::new(b"hello".to_vec(), None))
            .await?;
        fs::remove_file(entry_path(&store, &key).join(BODY_FILE)).expect("remove body");
        assert!(matches!(
            store.get(&key).await,
            Err(CacheStoreError::Corrupt { .. })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn reports_a_truncated_body() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("truncated-body");
        store
            .put(&key, &CachedObject::new(b"hello".to_vec(), None))
            .await?;
        fs::write(entry_path(&store, &key).join(BODY_FILE), b"hel").expect("truncate body");
        assert!(matches!(
            store.get(&key).await,
            Err(CacheStoreError::Corrupt { .. })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn rejects_an_unknown_entry_format() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("format");
        store
            .put(&key, &CachedObject::new(b"hello".to_vec(), None))
            .await?;
        let entry = entry_path(&store, &key);
        let mut metadata = read_metadata(&entry);
        metadata.format = FORMAT_VERSION + 1;
        write_metadata(&entry, &metadata);
        assert!(matches!(
            store.get(&key).await,
            Err(CacheStoreError::Corrupt { .. })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn rejects_an_unknown_key_version() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("key-version");
        store
            .put(&key, &CachedObject::new(b"hello".to_vec(), None))
            .await?;
        let entry = entry_path(&store, &key);
        let meta_path = entry.join(META_FILE);
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&meta_path).expect("metadata"))?;
        value["key"]["version"] = serde_json::json!(CACHE_KEY_VERSION + 1);
        fs::write(&meta_path, serde_json::to_vec(&value)?).expect("metadata");
        assert!(matches!(
            store.get(&key).await,
            Err(CacheStoreError::Corrupt { .. })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn rejects_metadata_for_another_key() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("original");
        store
            .put(&key, &CachedObject::new(b"hello".to_vec(), None))
            .await?;
        let entry = entry_path(&store, &key);
        let mut metadata = read_metadata(&entry);
        metadata.key = key_for("another");
        write_metadata(&entry, &metadata);
        assert!(matches!(
            store.get(&key).await,
            Err(CacheStoreError::Corrupt { .. })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn reports_a_digest_mismatch_and_evicts_the_entry() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("digest");
        let object = CachedObject::new(b"hello".to_vec(), None);
        store.put(&key, &object).await?;
        let entry = entry_path(&store, &key);
        // Same length as the recorded body, so only the digest check catches
        // the change.
        fs::write(entry.join(BODY_FILE), b"world").expect("corrupt body");
        let Err(CacheStoreError::DigestMismatch {
            expected, actual, ..
        }) = store.get(&key).await
        else {
            panic!("expected a digest mismatch");
        };
        assert_eq!(expected, object.digest.as_str());
        assert_eq!(actual, ContentDigest::sha256(b"world").to_string());
        assert!(store.get(&key).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn overwrites_an_existing_entry() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("overwrite");
        store
            .put(&key, &CachedObject::new(b"first".to_vec(), None))
            .await?;
        let object = CachedObject::new(b"second".to_vec(), Some("text/plain".to_owned()));
        store.put(&key, &object).await?;
        let stored = store.get(&key).await?.expect("stored object");
        assert_eq!(&*stored.bytes, b"second");
        assert_eq!(stored.digest, object.digest);
        assert_eq!(stored.media_type.as_deref(), Some("text/plain"));
        assert_eq!(
            entry_file_names(&entry_path(&store, &key)),
            vec!["body", "meta.json"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn leaves_no_temporary_files_after_a_write() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = DiskStore::new(temp.path().join("cache"))?;
        let key = key_for("no-temporaries");
        store
            .put(&key, &CachedObject::new(b"hello".to_vec(), None))
            .await?;
        assert_eq!(
            entry_file_names(&entry_path(&store, &key)),
            vec!["body", "meta.json"]
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn keeps_concurrent_writers_consistent() -> Result<(), CacheStoreError> {
        let temp = TempDir::new().expect("temp dir");
        let store = Arc::new(DiskStore::new(temp.path().join("cache"))?);
        let mut writers = Vec::new();
        for index in 0..8u8 {
            let store = Arc::clone(&store);
            let key = key_for("concurrent");
            writers.push(tokio::spawn(async move {
                let object = CachedObject::new(format!("body-{index}").into_bytes(), None);
                store.put(&key, &object).await
            }));
        }
        for writer in writers {
            writer.await.expect("writer task")?;
        }
        let stored = store
            .get(&key_for("concurrent"))
            .await?
            .expect("stored object");
        assert_eq!(stored.digest, ContentDigest::sha256(&stored.bytes));
        let body = std::str::from_utf8(&stored.bytes).expect("utf-8 body");
        assert!((0..8).any(|index| body == format!("body-{index}")));
        Ok(())
    }
}
