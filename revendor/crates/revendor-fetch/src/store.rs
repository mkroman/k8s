//! Cache backends.

use std::collections::HashMap;
use std::fmt::Debug;
use std::sync::RwLock;

use async_trait::async_trait;

use crate::error::CacheStoreError;
use crate::key::CacheKey;
use crate::object::CachedObject;

/// A storage backend for cached objects.
#[async_trait]
pub trait CacheStore: Debug + Send + Sync {
    /// Reads an object by key.
    ///
    /// # Errors
    ///
    /// Returns [`CacheStoreError`] when the backend cannot read or validate
    /// the entry. A missing entry is `Ok(None)`.
    async fn get(&self, key: &CacheKey) -> Result<Option<CachedObject>, CacheStoreError>;

    /// Writes an object by key.
    ///
    /// # Errors
    ///
    /// Returns [`CacheStoreError`] when the backend cannot write the entry.
    async fn put(&self, key: &CacheKey, object: &CachedObject) -> Result<(), CacheStoreError>;
}

/// An in-memory cache backend.
#[derive(Debug, Default)]
pub struct MemoryStore {
    entries: RwLock<HashMap<CacheKey, CachedObject>>,
}

impl MemoryStore {
    /// Creates an empty memory store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl CacheStore for MemoryStore {
    async fn get(&self, key: &CacheKey) -> Result<Option<CachedObject>, CacheStoreError> {
        let entries = self.entries.read().map_err(|_| CacheStoreError::Poisoned)?;
        Ok(entries.get(key).cloned())
    }

    async fn put(&self, key: &CacheKey, object: &CachedObject) -> Result<(), CacheStoreError> {
        self.entries
            .write()
            .map_err(|_| CacheStoreError::Poisoned)?
            .insert(key.clone(), object.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use revendor_core::RepositoryId;

    use super::{CacheStore, MemoryStore};
    use crate::error::CacheStoreError;
    use crate::key::{CacheKey, ContentDigest, ObjectId};
    use crate::object::CachedObject;

    fn key() -> CacheKey {
        CacheKey::new(
            RepositoryId::github("owner/name").expect("repository"),
            ObjectId::Commit {
                commit: "abc".to_owned(),
            },
        )
    }

    #[tokio::test]
    async fn round_trips_an_object() -> Result<(), CacheStoreError> {
        let store = MemoryStore::new();
        let object = CachedObject::new(b"hello".to_vec(), Some("text/plain".to_owned()));
        store.put(&key(), &object).await?;
        let stored = store
            .get(&key())
            .await?
            .expect("the stored object should be present");
        assert_eq!(&*stored.bytes, b"hello");
        assert_eq!(stored.digest, ContentDigest::sha256(b"hello"));
        assert_eq!(stored.media_type.as_deref(), Some("text/plain"));
        Ok(())
    }

    #[tokio::test]
    async fn misses_an_unknown_key() -> Result<(), CacheStoreError> {
        let store = MemoryStore::new();
        assert!(
            store.get(&key()).await?.is_none(),
            "an empty store must report a miss"
        );
        Ok(())
    }
}
