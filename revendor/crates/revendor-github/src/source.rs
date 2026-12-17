//! Cache-backed [`SourceClient`] reads for GitHub.
//!
//! Every read first consults the shared cache under a platform-qualified key.
//! Cache misses call the corresponding `fetch_*` method, which talks to the
//! GitHub API. Writes such as [`Client::publish`](crate::Client::publish) never
//! consult the cache.
//!
//! The root re-exports the repository identity helper; the [`SourceClient`]
//! implementation lives in `client`, and cache-backed reads and cache key and
//! policy helpers live in `cache`.

mod cache;
mod client;

pub(crate) use client::repository_id;
