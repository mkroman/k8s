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

mod download;
mod error;
mod http;
mod publish;
mod releases;

pub use error::{GithubError, Result};
pub use publish::PublishOutcome;

/// Base URL of the GitHub API.
const API: &str = "https://api.github.com";

/// Hosts a release asset redirect may point at.
const DOWNLOAD_HOSTS: &[&str] = &[
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
    "raw.githubusercontent.com",
];

/// A GitHub client with an optional token.
#[derive(Clone)]
pub struct Client {
    api: reqwest::Client,
    download: reqwest::Client,
    token: Option<String>,
}

impl Client {
    /// Builds a client. Without a token, API requests are anonymous and rate
    /// limited to 60 per hour per IP.
    pub fn new(token: Option<String>) -> Result<Self> {
        let api = reqwest::Client::builder()
            .user_agent(concat!("revendor/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let download = reqwest::Client::builder()
            .user_agent(concat!("revendor/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            api,
            download,
            token,
        })
    }

    /// Returns the token, if one was configured.
    fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Adds authentication to an API request when a token is configured.
    fn authenticated(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self.token() {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }
}

impl std::fmt::Debug for Client {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Client")
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .finish_non_exhaustive()
    }
}

/// Finds a token from the environment, falling back to the `gh` CLI.
///
/// This is the only place `revendor` shells out; the token never appears in
/// logs or command output.
#[must_use]
pub fn discover_token() -> Option<String> {
    for variable in ["REVENDOR_TOKEN", "GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(value) = std::env::var(variable)
            && !value.trim().is_empty()
        {
            return Some(value);
        }
    }
    let output = std::process::Command::new("gh")
        .args(["auth", "token"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let token = String::from_utf8(output.stdout).ok()?;
    let token = token.trim().to_owned();
    (!token.is_empty()).then_some(token)
}
