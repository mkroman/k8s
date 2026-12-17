//! The shared immutable cache.
//!
//! The root re-exports [`CacheLimits`], [`ImmutableCache`] and [`CacheHandle`];
//! [`ImmutableCache`] and its supporting helpers live in `immutable`,
//! [`CacheHandle`] lives in `handle`, and the cache tests live in `tests`.

mod handle;
mod immutable;
#[cfg(test)]
mod tests;

pub use handle::CacheHandle;
pub use immutable::{CacheLimits, ImmutableCache};
