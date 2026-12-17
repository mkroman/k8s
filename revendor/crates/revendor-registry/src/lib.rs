//! OCI Distribution v2 registry client for `revendor` live sources.
//!
//! The crate parses OCI repository references (including Docker Hub
//! canonicalization), validates SHA-256 content digests, lists repository
//! tags with bounded `Link` pagination, and resolves tags or digests to
//! manifest digests with `Docker-Content-Digest` verification. It requests
//! anonymous bearer tokens from registry challenges and caches them for the
//! client's lifetime. It does not download image layers or blobs.
//!
//! HTTP redirects are disabled. Every URL placed in an error is stripped of
//! credentials, query strings, and fragments, and bearer tokens and basic-auth
//! credentials are never logged or included in errors. Registry challenge
//! `realm` URLs are trusted as sent by the registry; only point the client at
//! registries you trust.

mod auth;
mod client;
mod error;
mod http;
mod types;

pub use client::RegistryClient;
pub use error::{RegistryError, Result};
pub use types::{OciDigest, RegistryRepository, ResolvedManifest, TagList};
