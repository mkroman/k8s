//! GitHub API client, artifact downloads, and pull request publishing.
//!
//! The client owns one HTTP client with a fixed user agent and automatic
//! redirects disabled. Authentication is applied per request: API calls and
//! the initial release asset request carry the configured token when present,
//! while redirect hops and Quay requests are sent anonymously.
//!
//! Release asset downloads follow a bounded number of redirects manually,
//! checking every hop against an explicit host allowlist. Query strings are
//! never logged and are stripped from errors, because release asset URLs carry
//! short-lived signatures.

mod client;
mod download;
mod error;
mod http;
mod issues;
mod publish;
mod pulls;
mod quay;
mod releases;
mod repository;
mod source;

pub use client::{Client, discover_token};
pub use error::{GithubError, Result};
pub use publish::PublishOutcome;
