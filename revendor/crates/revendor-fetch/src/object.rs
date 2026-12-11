//! A cached upstream response body.

use std::sync::Arc;

use jiff::Timestamp;

use crate::key::ContentDigest;

/// One cached response body and its integrity metadata.
#[derive(Debug, Clone)]
pub struct CachedObject {
    /// The response bytes.
    pub bytes: Arc<[u8]>,
    /// The SHA-256 digest of the response bytes.
    pub digest: ContentDigest,
    /// The upstream media type, when it was recorded.
    pub media_type: Option<String>,
    /// When the object entered the cache.
    pub fetched_at: Timestamp,
}

impl CachedObject {
    /// Wraps response bytes and computes their digest.
    #[must_use]
    pub fn new(bytes: Vec<u8>, media_type: Option<String>) -> Self {
        let digest = ContentDigest::sha256(&bytes);
        Self {
            bytes: Arc::from(bytes),
            digest,
            media_type,
            fetched_at: Timestamp::now(),
        }
    }

    /// Returns the response body length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Returns whether the response body is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}
