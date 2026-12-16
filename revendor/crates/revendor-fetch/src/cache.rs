//! The shared immutable cache and its supporting modules.
//!
//! The module root owns [`CacheLimits`], [`ImmutableCache`] and digest
//! verification. [`CacheHandle`] lives in a submodule and is re-exported here,
//! and the cache tests live in their own submodule.

mod handle;
#[cfg(test)]
mod tests;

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

pub use handle::CacheHandle;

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
