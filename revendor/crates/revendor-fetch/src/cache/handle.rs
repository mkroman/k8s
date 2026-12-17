//! The enabled/disabled cache handle.

use std::error::Error;
use std::future::Future;
use std::sync::Arc;

use crate::error::CacheError;
use crate::key::CacheKey;
use crate::object::CachedObject;
use crate::policy::CachePolicy;

use super::ImmutableCache;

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
        E: Error + Send + Sync + 'static,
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
