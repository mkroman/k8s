//! Errors raised by the upstream cache and source clients.

use std::error::Error;
use std::io::Error as IoError;
use std::path::PathBuf;

use revendor_core::SourcePlatform;
use serde_json::Error as JsonError;
use thiserror::Error;
use tokio::task::JoinError;

/// Errors raised by a cache backend.
#[derive(Debug, Error)]
#[must_use]
pub enum CacheStoreError {
    /// Reading or writing a cache file failed.
    #[error("cache I/O error at {path}: {source}")]
    Io {
        /// The path involved in the operation.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: IoError,
    },
    /// A cache entry is malformed or incomplete.
    #[error("corrupt cache entry at {path}: {reason}")]
    Corrupt {
        /// The path involved in the operation.
        path: PathBuf,
        /// A description of the inconsistency.
        reason: String,
    },
    /// A cache entry's bytes do not match its recorded digest.
    #[error("cache entry {path} hashes to {actual}, expected {expected}")]
    DigestMismatch {
        /// The path involved in the operation.
        path: PathBuf,
        /// The digest recorded in the entry.
        expected: String,
        /// The digest computed from the entry's bytes.
        actual: String,
    },
    /// Cache metadata could not be decoded or encoded.
    #[error("cache metadata error: {0}")]
    Json(#[from] JsonError),
    /// A cache lock is poisoned.
    #[error("cache lock is poisoned")]
    Poisoned,
    /// A blocking cache task panicked or was cancelled.
    #[error("cache task failed: {0}")]
    Task(#[from] JoinError),
}

/// Errors raised by the cache or by an upstream fetch behind it.
#[derive(Debug, Error)]
#[must_use]
pub enum CacheError<E> {
    /// The cache backend failed.
    ///
    /// `get_or_fetch` logs backend failures and treats them as misses, so this
    /// variant is only returned by direct cache-store operations.
    #[error(transparent)]
    Store(#[from] CacheStoreError),
    /// The upstream fetch failed.
    #[error("upstream fetch failed")]
    Fetch(#[source] E),
}

impl<E: Error + 'static> CacheError<E> {
    /// Wraps an upstream fetch error.
    pub const fn fetch(error: E) -> Self {
        Self::Fetch(error)
    }
}

/// Errors raised by an upstream source client.
#[derive(Debug, Error)]
#[must_use]
pub enum SourceError {
    /// No client is registered for the requested platform.
    #[error("unsupported source platform {platform}")]
    UnsupportedPlatform {
        /// The platform without a registered client.
        platform: SourcePlatform,
    },
    /// The upstream API returned an unsuccessful HTTP status.
    #[error("HTTP {status} from {url}")]
    Http {
        /// The HTTP status code.
        status: u16,
        /// The sanitized request URL.
        url: String,
    },
    /// A network request failed.
    #[error("network error: {0}")]
    Network(String),
    /// An upstream response could not be decoded.
    #[error("decode error: {0}")]
    Decode(String),
    /// An upstream object does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// A download exceeded its configured limit.
    #[error("download exceeds the {limit}-byte limit")]
    TooLarge {
        /// The configured byte limit.
        limit: u64,
    },
    /// The cache failed while serving the request.
    #[error("cache error: {0}")]
    Cache(String),
    /// A platform-specific error that has no more specific shared variant.
    #[error("{0}")]
    Other(String),
}
