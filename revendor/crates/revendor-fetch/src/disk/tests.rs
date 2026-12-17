use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use revendor_core::RepositoryId;
use revendor_core::digest;
use serde_json::Value;
use tempfile::TempDir;

use super::entry::EntryMetadata;
use super::store::{BODY_FILE, DiskStore, ENTRIES_DIR, FORMAT_VERSION, LOCKS_DIR, META_FILE};
use crate::error::CacheStoreError;
use crate::key::{CACHE_KEY_VERSION, CacheKey, ContentDigest, ObjectId};
use crate::object::CachedObject;
use crate::store::CacheStore;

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
    store
        .root()
        .join(ENTRIES_DIR)
        .join(digest::sha256_hex(&canonical))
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
    let store = DiskStore::try_new(&root)?;
    assert_eq!(store.root(), root.as_path());
    assert!(
        root.join(ENTRIES_DIR).is_dir(),
        "the entries directory should be created"
    );
    assert!(
        root.join(ENTRIES_DIR).join(LOCKS_DIR).is_dir(),
        "the lock directory should be created"
    );
    Ok(())
}

#[tokio::test]
async fn round_trips_an_object() -> Result<(), CacheStoreError> {
    let temp = TempDir::new().expect("temp dir");
    let store = DiskStore::try_new(temp.path().join("cache"))?;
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
    let store = DiskStore::try_new(temp.path().join("cache"))?;
    let key = key_for("layout");
    let object = CachedObject::new(b"hello".to_vec(), Some("text/plain".to_owned()));
    store.put(&key, &object).await?;
    let entry = entry_path(&store, &key);
    assert!(
        entry.join(BODY_FILE).is_file(),
        "the body file should be written under the hashed entry directory"
    );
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
    let store = DiskStore::try_new(temp.path().join("cache"))?;
    let key = key_for("missing");
    assert!(
        store.get(&key).await?.is_none(),
        "an unknown key should be a cache miss"
    );
    assert!(
        !entry_path(&store, &key).exists(),
        "reading a missing key must not create an entry directory"
    );
    Ok(())
}

#[tokio::test]
async fn reports_invalid_metadata() -> Result<(), CacheStoreError> {
    let temp = TempDir::new().expect("temp dir");
    let store = DiskStore::try_new(temp.path().join("cache"))?;
    let key = key_for("invalid-metadata");
    store
        .put(&key, &CachedObject::new(b"hello".to_vec(), None))
        .await?;
    fs::write(entry_path(&store, &key).join(META_FILE), b"{ not json").expect("corrupt metadata");
    let error = store
        .get(&key)
        .await
        .expect_err("invalid metadata should be rejected");
    assert!(
        matches!(&error, CacheStoreError::Corrupt { .. }),
        "expected a corrupt-cache error, got {error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn reports_a_missing_metadata_file() -> Result<(), CacheStoreError> {
    let temp = TempDir::new().expect("temp dir");
    let store = DiskStore::try_new(temp.path().join("cache"))?;
    let key = key_for("missing-metadata");
    let entry = entry_path(&store, &key);
    fs::create_dir_all(&entry).expect("entry directory");
    fs::write(entry.join(BODY_FILE), b"orphan").expect("body");
    let error = store
        .get(&key)
        .await
        .expect_err("missing metadata should be rejected");
    assert!(
        matches!(&error, CacheStoreError::Corrupt { .. }),
        "expected a corrupt-cache error, got {error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn reports_a_missing_body() -> Result<(), CacheStoreError> {
    let temp = TempDir::new().expect("temp dir");
    let store = DiskStore::try_new(temp.path().join("cache"))?;
    let key = key_for("missing-body");
    store
        .put(&key, &CachedObject::new(b"hello".to_vec(), None))
        .await?;
    fs::remove_file(entry_path(&store, &key).join(BODY_FILE)).expect("remove body");
    let error = store
        .get(&key)
        .await
        .expect_err("missing body should be rejected");
    assert!(
        matches!(&error, CacheStoreError::Corrupt { .. }),
        "expected a corrupt-cache error, got {error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn reports_a_truncated_body() -> Result<(), CacheStoreError> {
    let temp = TempDir::new().expect("temp dir");
    let store = DiskStore::try_new(temp.path().join("cache"))?;
    let key = key_for("truncated-body");
    store
        .put(&key, &CachedObject::new(b"hello".to_vec(), None))
        .await?;
    fs::write(entry_path(&store, &key).join(BODY_FILE), b"hel").expect("truncate body");
    let error = store
        .get(&key)
        .await
        .expect_err("truncated body should be rejected");
    assert!(
        matches!(&error, CacheStoreError::Corrupt { .. }),
        "expected a corrupt-cache error, got {error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn rejects_an_unknown_entry_format() -> Result<(), CacheStoreError> {
    let temp = TempDir::new().expect("temp dir");
    let store = DiskStore::try_new(temp.path().join("cache"))?;
    let key = key_for("format");
    store
        .put(&key, &CachedObject::new(b"hello".to_vec(), None))
        .await?;
    let entry = entry_path(&store, &key);
    let mut metadata = read_metadata(&entry);
    metadata.format = FORMAT_VERSION + 1;
    write_metadata(&entry, &metadata);
    let error = store
        .get(&key)
        .await
        .expect_err("unknown entry format should be rejected");
    assert!(
        matches!(&error, CacheStoreError::Corrupt { .. }),
        "expected a corrupt-cache error, got {error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn rejects_an_unknown_key_version() -> Result<(), CacheStoreError> {
    let temp = TempDir::new().expect("temp dir");
    let store = DiskStore::try_new(temp.path().join("cache"))?;
    let key = key_for("key-version");
    store
        .put(&key, &CachedObject::new(b"hello".to_vec(), None))
        .await?;
    let entry = entry_path(&store, &key);
    let meta_path = entry.join(META_FILE);
    let mut value: Value = serde_json::from_slice(&fs::read(&meta_path).expect("metadata"))?;
    value["key"]["version"] = serde_json::json!(CACHE_KEY_VERSION + 1);
    fs::write(&meta_path, serde_json::to_vec(&value)?).expect("metadata");
    let error = store
        .get(&key)
        .await
        .expect_err("unknown key version should be rejected");
    assert!(
        matches!(&error, CacheStoreError::Corrupt { .. }),
        "expected a corrupt-cache error, got {error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn rejects_metadata_for_another_key() -> Result<(), CacheStoreError> {
    let temp = TempDir::new().expect("temp dir");
    let store = DiskStore::try_new(temp.path().join("cache"))?;
    let key = key_for("original");
    store
        .put(&key, &CachedObject::new(b"hello".to_vec(), None))
        .await?;
    let entry = entry_path(&store, &key);
    let mut metadata = read_metadata(&entry);
    metadata.key = key_for("another");
    write_metadata(&entry, &metadata);
    let error = store
        .get(&key)
        .await
        .expect_err("metadata for another key should be rejected");
    assert!(
        matches!(&error, CacheStoreError::Corrupt { .. }),
        "expected a corrupt-cache error, got {error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn reports_a_digest_mismatch_and_evicts_the_entry() -> Result<(), CacheStoreError> {
    let temp = TempDir::new().expect("temp dir");
    let store = DiskStore::try_new(temp.path().join("cache"))?;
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
    assert!(
        store.get(&key).await?.is_none(),
        "the mismatched entry should have been evicted"
    );
    Ok(())
}

#[tokio::test]
async fn overwrites_an_existing_entry() -> Result<(), CacheStoreError> {
    let temp = TempDir::new().expect("temp dir");
    let store = DiskStore::try_new(temp.path().join("cache"))?;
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
    let store = DiskStore::try_new(temp.path().join("cache"))?;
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
    let store = Arc::new(DiskStore::try_new(temp.path().join("cache"))?);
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
    assert!(
        (0..8).any(|index| body == format!("body-{index}")),
        "the stored body should be one complete writer's output, got {body:?}"
    );
    Ok(())
}
