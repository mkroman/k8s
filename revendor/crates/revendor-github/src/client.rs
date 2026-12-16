//! The GitHub client and token discovery.

use revendor_fetch::CacheHandle;

use crate::error::Result;

/// A GitHub client with an optional token, one HTTP client, and a shared
/// upstream cache.
#[derive(Clone)]
pub struct Client {
    pub(crate) http: reqwest::Client,
    pub(crate) cache: CacheHandle,
    token: Option<String>,
}

impl Client {
    /// Builds a client. Without a token, API requests are anonymous and rate
    /// limited to 60 per hour per IP.
    ///
    /// The HTTP client uses the crate user agent and disables automatic
    /// redirects so callers can authenticate each hop explicitly.
    ///
    /// Read requests go through `cache`; publishing and other writes never do.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`](crate::GithubError) when a `reqwest` client
    /// cannot be constructed, for example when the TLS backend cannot be
    /// initialised.
    pub fn new(token: Option<String>, cache: CacheHandle) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("revendor/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { http, cache, token })
    }

    /// Returns a client that shares this client's HTTP client and token but
    /// uses `cache` for subsequent reads.
    ///
    /// This avoids constructing another `reqwest` client and its connection
    /// pool when a caller needs cached and uncached views of the same
    /// upstream.
    #[must_use]
    pub fn with_cache(&self, cache: CacheHandle) -> Self {
        Self {
            http: self.http.clone(),
            cache,
            token: self.token.clone(),
        }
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use revendor_fetch::ImmutableCache;

    use super::*;

    #[test]
    fn with_cache_shares_the_token_and_replaces_the_cache() -> Result<()> {
        let cache = CacheHandle::enabled(Arc::new(ImmutableCache::new()));
        let client = Client::new(Some("secret".to_owned()), cache)?;
        let uncached = client.with_cache(CacheHandle::disabled());
        assert_eq!(uncached.token(), Some("secret"));
        assert!(client.cache.is_enabled());
        assert!(!uncached.cache.is_enabled());
        Ok(())
    }

    #[test]
    fn debug_redacts_the_token_on_all_cache_views() -> Result<()> {
        let client = Client::new(Some("secret".to_owned()), CacheHandle::disabled())?;
        let uncached = client.with_cache(CacheHandle::enabled(Arc::new(ImmutableCache::new())));
        for client in [&client, &uncached] {
            let debug = format!("{client:?}");
            assert!(!debug.contains("secret"));
            assert!(debug.contains("<redacted>"));
        }
        Ok(())
    }
}
