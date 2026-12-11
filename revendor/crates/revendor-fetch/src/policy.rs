//! How long a cache entry may live.

/// The lifetime policy for one cache entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CachePolicy {
    /// Content-addressed data that never changes for the same key.
    ///
    /// Immutable entries may be written to a persistent cache backend.
    Immutable,
    /// Mutable data that is only memoized for the current process.
    ///
    /// Release listings, tag-to-commit resolutions and pull request state use
    /// this policy; they are never written to disk.
    RunSnapshot,
}
