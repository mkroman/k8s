//! The shared immutable cache and its enabled/disabled handle.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use tokio::sync::{Mutex, OnceCell};
use tracing::warn;

use crate::error::CacheError;
use crate::key::{CacheKey, ContentDigest};
use crate::object::CachedObject;
use crate::policy::CachePolicy;
use crate::store::{CacheStore, MemoryStore};

/// Memory sizing limits for the cache.
#[derive(Debug, Clone, Copy)]
pub struct CacheLimits {
    /// Maximum size of an entry kept in the in-memory store.
    pub max_memory_entry_bytes: usize,
}

impl Default for CacheLimits {
    fn default() -> Self {
        Self {
            max_memory_entry_bytes: 8 * 1024 * 1024,
        }
    }
}

/// A cache with a memory store and an optional persistent backend.
#[derive(Debug)]
pub struct ImmutableCache {
    memory: MemoryStore,
    persistent: Option<Arc<dyn CacheStore>>,
    inflight: Mutex<HashMap<CacheKey, Arc<OnceCell<Arc<CachedObject>>>>>,
    limits: CacheLimits,
}

impl ImmutableCache {
    /// Creates a memory-only cache with the default limits.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(CacheLimits::default())
    }

    /// Creates a memory-only cache with explicit limits.
    #[must_use]
    pub fn with_limits(limits: CacheLimits) -> Self {
        Self {
            memory: MemoryStore::new(),
            persistent: None,
            inflight: Mutex::new(HashMap::new()),
            limits,
        }
    }

    /// Attaches a persistent backend for [`CachePolicy::Immutable`] entries.
    #[must_use]
    pub fn with_persistent(mut self, store: Arc<dyn CacheStore>) -> Self {
        self.persistent = Some(store);
        self
    }

    /// Returns a cached object after verifying its digest, falling back to the
    /// persistent backend for immutable entries.
    async fn get_cached(&self, key: &CacheKey, policy: CachePolicy) -> Option<Arc<CachedObject>> {
        match self.memory.get(key).await {
            Ok(Some(object)) => return verified(key, object),
            Ok(None) => {}
            Err(error) => warn!(%error, "memory cache read failed"),
        }
        if policy == CachePolicy::Immutable
            && let Some(persistent) = &self.persistent
        {
            match persistent.get(key).await {
                Ok(Some(object)) => {
                    let object = verified(key, object)?;
                    if object.len() <= self.limits.max_memory_entry_bytes
                        && let Err(error) = self.memory.put(key, object.as_ref()).await
                    {
                        warn!(%error, "memory cache fill failed");
                    }
                    return Some(object);
                }
                Ok(None) => {}
                Err(error) => warn!(%error, "persistent cache read failed"),
            }
        }
        None
    }

    async fn store(&self, key: &CacheKey, policy: CachePolicy, object: &CachedObject) {
        if object.len() <= self.limits.max_memory_entry_bytes
            && let Err(error) = self.memory.put(key, object).await
        {
            warn!(%error, "memory cache write failed");
        }
        if policy == CachePolicy::Immutable
            && let Some(persistent) = &self.persistent
            && let Err(error) = persistent.put(key, object).await
        {
            warn!(%error, "persistent cache write failed");
        }
    }

    async fn cell(&self, key: &CacheKey) -> Arc<OnceCell<Arc<CachedObject>>> {
        let mut inflight = self.inflight.lock().await;
        Arc::clone(
            inflight
                .entry(key.clone())
                .or_insert_with(|| Arc::new(OnceCell::new())),
        )
    }

    /// Returns a cached object or fetches it once, sharing the result with
    /// concurrent callers for the same key.
    ///
    /// A cache backend failure is logged and treated as a miss; it never
    /// replaces a successful upstream response. The caller that performs the
    /// fetch sees its error; the empty single-flight cell is retained and a
    /// later caller (including one that was waiting) retries it.
    ///
    /// # Errors
    ///
    /// Returns [`CacheError::Fetch`] when `fetch` fails.
    pub async fn get_or_fetch<F, Fut, E>(
        &self,
        key: CacheKey,
        policy: CachePolicy,
        fetch: F,
    ) -> Result<Arc<CachedObject>, CacheError<E>>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Vec<u8>, E>> + Send,
        E: std::error::Error + Send + Sync + 'static,
    {
        if let Some(object) = self.get_cached(&key, policy).await {
            return Ok(object);
        }
        let cell = self.cell(&key).await;
        let result = cell
            .get_or_try_init(|| async {
                let bytes = fetch().await.map_err(CacheError::Fetch)?;
                let object = Arc::new(CachedObject::new(bytes, None));
                self.store(&key, policy, &object).await;
                Ok(object)
            })
            .await;
        // Keep a completed cell so a caller that missed the cache does not
        // create a second cell and fetch the same key again. An oversized
        // result is not stored in memory, so drop its cell as well instead of
        // pinning the bytes in the single-flight map. A failed cell stays
        // empty and is retried.
        if result
            .as_ref()
            .is_ok_and(|object| object.len() > self.limits.max_memory_entry_bytes)
        {
            self.inflight.lock().await.remove(&key);
        }
        result.map(Arc::clone)
    }
}

impl Default for ImmutableCache {
    fn default() -> Self {
        Self::new()
    }
}

/// A cache that can be enabled or explicitly bypassed.
#[derive(Debug, Clone)]
pub enum CacheHandle {
    /// Use the wrapped cache.
    Enabled(Arc<ImmutableCache>),
    /// Fetch directly without reading or writing a cache.
    Disabled,
}

impl CacheHandle {
    /// Builds an enabled handle.
    #[must_use]
    pub const fn enabled(cache: Arc<ImmutableCache>) -> Self {
        Self::Enabled(cache)
    }

    /// Builds a disabled handle.
    #[must_use]
    pub const fn disabled() -> Self {
        Self::Disabled
    }

    /// Returns whether the handle reads or writes a cache.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        matches!(self, Self::Enabled(_))
    }

    /// Returns a cached object or invokes `fetch`.
    ///
    /// # Errors
    ///
    /// Returns [`CacheError::Fetch`] when `fetch` fails.
    pub async fn get_or_fetch<F, Fut, E>(
        &self,
        key: CacheKey,
        policy: CachePolicy,
        fetch: F,
    ) -> Result<Arc<CachedObject>, CacheError<E>>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Vec<u8>, E>> + Send,
        E: std::error::Error + Send + Sync + 'static,
    {
        match self {
            Self::Enabled(cache) => cache.get_or_fetch(key, policy, fetch).await,
            Self::Disabled => {
                let bytes = fetch().await.map_err(CacheError::Fetch)?;
                Ok(Arc::new(CachedObject::new(bytes, None)))
            }
        }
    }
}

/// Rejects a cached object whose bytes do not match its recorded digest.
fn verified(key: &CacheKey, object: CachedObject) -> Option<Arc<CachedObject>> {
    let digest = ContentDigest::sha256(&object.bytes);
    if digest != object.digest {
        warn!(
            key = %key.fingerprint(),
            expected = %object.digest,
            actual = %digest,
            "discarding a cached object with a mismatched digest"
        );
        return None;
    }
    Some(Arc::new(object))
}

#[cfg(test)]
mod tests {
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

        async fn put(
            &self,
            _key: &CacheKey,
            _object: &CachedObject,
        ) -> Result<(), CacheStoreError> {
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
}
