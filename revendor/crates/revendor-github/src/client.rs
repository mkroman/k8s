//! The GitHub client and token discovery.

use revendor_fetch::CacheHandle;

use crate::error::Result;

/// A GitHub client with an optional token and a shared upstream cache.
#[derive(Clone)]
pub struct Client {
    pub(crate) api: reqwest::Client,
    pub(crate) download: reqwest::Client,
    pub(crate) cache: CacheHandle,
    token: Option<String>,
}

impl Client {
    /// Builds a client. Without a token, API requests are anonymous and rate
    /// limited to 60 per hour per IP.
    ///
    /// Read requests go through `cache`; publishing and other writes never do.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`](crate::GithubError) when a `reqwest` client
    /// cannot be constructed, for example when the TLS backend cannot be
    /// initialised.
    pub fn new(token: Option<String>, cache: CacheHandle) -> Result<Self> {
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
            cache,
            token,
        })
    }

    /// Returns the token, if one was configured.
    fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Adds authentication to an API request when a token is configured.
    pub(crate) fn authenticated(
        &self,
        request: reqwest::RequestBuilder,
    ) -> reqwest::RequestBuilder {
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
