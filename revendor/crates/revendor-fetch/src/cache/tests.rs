use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;

use super::*;
use crate::{CacheStoreError, ContentDigest, ObjectId};
use revendor_core::RepositoryId;

fn key() -> CacheKey {
    key_for("abc")
}

fn key_for(commit: &str) -> CacheKey {
    CacheKey::new(
        RepositoryId::github("owner/name").expect("repository"),
        ObjectId::Commit {
            commit: commit.to_owned(),
        },
    )
}

fn cache() -> ImmutableCache {
    ImmutableCache::new()
}

#[tokio::test]
async fn serves_a_second_request_from_memory() -> Result<(), CacheError<std::io::Error>> {
    let cache = cache();
    let calls = AtomicUsize::new(0);
    let fetch = || {
        calls.fetch_add(1, Ordering::SeqCst);
        async { Ok(b"hello".to_vec()) }
    };
    cache
        .get_or_fetch(key(), CachePolicy::Immutable, fetch)
        .await?;
    cache
        .get_or_fetch(key(), CachePolicy::Immutable, || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(b"hello".to_vec())
        })
        .await?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn single_flights_concurrent_misses() -> Result<(), CacheError<std::io::Error>> {
    let cache = cache();
    let calls = AtomicUsize::new(0);
    let first = cache.get_or_fetch(key(), CachePolicy::Immutable, || async {
        calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(25)).await;
        Ok(b"hello".to_vec())
    });
    let second = cache.get_or_fetch(key(), CachePolicy::Immutable, || async {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(b"hello".to_vec())
    });
    let (first, second) = tokio::join!(first, second);
    first?;
    second?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn disabled_handle_fetches_every_time() -> Result<(), CacheError<std::io::Error>> {
    let handle = CacheHandle::disabled();
    let calls = AtomicUsize::new(0);
    for _ in 0..2 {
        handle
            .get_or_fetch(key(), CachePolicy::Immutable, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(b"hello".to_vec())
            })
            .await?;
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    Ok(())
}

#[derive(Debug, Default)]
struct CountingStore {
    objects: Mutex<HashMap<CacheKey, CachedObject>>,
    calls: AtomicUsize,
}

#[async_trait]
impl CacheStore for CountingStore {
    async fn get(&self, key: &CacheKey) -> Result<Option<CachedObject>, CacheStoreError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.objects.lock().await.get(key).cloned())
    }

    async fn put(&self, key: &CacheKey, object: &CachedObject) -> Result<(), CacheStoreError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.objects
            .lock()
            .await
            .insert(key.clone(), object.clone());
        Ok(())
    }
}

#[tokio::test]
async fn only_immutable_entries_reach_the_persistent_store()
-> Result<(), CacheError<std::io::Error>> {
    let store = Arc::new(CountingStore::default());
    let persistent: Arc<dyn CacheStore> = store.clone();
    let cache = cache().with_persistent(persistent);
    cache
        .get_or_fetch(key_for("snapshot"), CachePolicy::RunSnapshot, || async {
            Ok(b"snapshot".to_vec())
        })
        .await?;
    assert_eq!(store.calls.load(Ordering::SeqCst), 0);
    cache
        .get_or_fetch(key_for("immutable"), CachePolicy::Immutable, || async {
            Ok(b"immutable".to_vec())
        })
        .await?;
    // One persistent miss followed by one persistent write.
    assert_eq!(store.calls.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn retries_after_a_failed_fetch() {
    let cache = cache();
    let calls = AtomicUsize::new(0);
    let first = cache
        .get_or_fetch(key(), CachePolicy::Immutable, || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err::<Vec<u8>, std::io::Error>(std::io::Error::other("upstream down"))
        })
        .await;
    assert!(first.is_err());
    cache
        .get_or_fetch(key(), CachePolicy::Immutable, || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok::<Vec<u8>, std::io::Error>(b"hello".to_vec())
        })
        .await
        .expect("retry succeeds");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn persistent_hits_respect_the_memory_limit() {
    let store = Arc::new(CountingStore::default());
    let object = CachedObject::new(b"hello".to_vec(), None);
    let key = key_for("cached");
    store.objects.lock().await.insert(key.clone(), object);
    store.calls.store(0, Ordering::SeqCst);
    let persistent: Arc<dyn CacheStore> = store.clone();
    let cache = ImmutableCache::with_limits(CacheLimits {
        max_memory_entry_bytes: 1,
    })
    .with_persistent(persistent);
    for _ in 0..2 {
        let object = cache
            .get_or_fetch(key.clone(), CachePolicy::Immutable, || async {
                Err::<Vec<u8>, std::io::Error>(std::io::Error::other("should not fetch"))
            })
            .await
            .expect("persistent hit");
        assert_eq!(&*object.bytes, b"hello");
    }
    // The persistent backend is consulted twice because the oversized
    // entry must not be copied into the memory store.
    assert_eq!(store.calls.load(Ordering::SeqCst), 2);
}

#[derive(Debug)]
struct BadStore;

#[async_trait]
impl CacheStore for BadStore {
    async fn get(&self, _key: &CacheKey) -> Result<Option<CachedObject>, CacheStoreError> {
        Ok(Some(CachedObject {
            bytes: Arc::from(b"corrupt".as_slice()),
            digest: ContentDigest::sha256(b"expected"),
            media_type: None,
            fetched_at: jiff::Timestamp::now(),
        }))
    }

    async fn put(&self, _key: &CacheKey, _object: &CachedObject) -> Result<(), CacheStoreError> {
        Ok(())
    }
}

#[tokio::test]
async fn ignores_a_persistent_entry_with_a_mismatched_digest() {
    let persistent: Arc<dyn CacheStore> = Arc::new(BadStore);
    let cache = cache().with_persistent(persistent);
    let object = cache
        .get_or_fetch(key(), CachePolicy::Immutable, || async {
            Ok::<Vec<u8>, std::io::Error>(b"upstream".to_vec())
        })
        .await
        .expect("upstream fetch");
    assert_eq!(&*object.bytes, b"upstream");
}

#[tokio::test]
async fn oversized_results_do_not_stay_in_the_single_flight_map()
-> Result<(), CacheError<std::io::Error>> {
    let cache = ImmutableCache::with_limits(CacheLimits {
        max_memory_entry_bytes: 1,
    });
    let calls = AtomicUsize::new(0);
    for _ in 0..2 {
        cache
            .get_or_fetch(key(), CachePolicy::Immutable, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok::<Vec<u8>, std::io::Error>(b"hello".to_vec())
            })
            .await?;
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    Ok(())
}

#[test]
fn content_digest_matches_the_bytes() {
    let object = CachedObject::new(b"hello".to_vec(), None);
    assert_eq!(object.digest, ContentDigest::sha256(b"hello"));
}
