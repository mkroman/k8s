//! GitHub API client, artifact downloads, and pull request publishing.
//!
//! The client uses two HTTP clients with different powers:
//!
//! - an authenticated API client for `api.github.com`, and
//! - an unauthenticated download client for release assets, which follows a
//!   bounded number of redirects between explicitly allowed hosts.
//!
//! Neither client logs query strings, because release asset URLs carry
//! short-lived signatures.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod client;
mod download;
mod error;
mod http;
mod publish;
mod releases;

pub use client::{Client, discover_token};
pub use error::{GithubError, Result};
pub use publish::PublishOutcome;
