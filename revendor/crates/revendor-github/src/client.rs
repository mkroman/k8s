//! The GitHub client and token discovery.

use std::fmt::{Debug, Formatter, Result as FmtResult};
use std::process::Command;

use reqwest::redirect::Policy;
use reqwest::{Client as ReqwestClient, RequestBuilder};
use revendor_fetch::CacheHandle;
use secrecy::SecretString;
use zeroize::Zeroizing;

use crate::error::Result;

/// A GitHub client with an optional token, one HTTP client, and a shared
/// upstream cache.
#[derive(Clone)]
pub struct Client {
    pub(crate) http: ReqwestClient,
    pub(crate) cache: CacheHandle,
    token: Option<SecretString>,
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
    pub fn try_new(token: Option<SecretString>, cache: CacheHandle) -> Result<Self> {
        let http = ReqwestClient::builder()
            .user_agent(concat!("revendor/", env!("CARGO_PKG_VERSION")))
            .redirect(Policy::none())
            .build()?;
        Ok(Self { http, cache, token })
    }

    /// Builds a client.
    ///
    /// Prefer [`Client::try_new`], which is the same constructor under the
    /// clearer name used by the rest of the workspace.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`](crate::GithubError) when a `reqwest` client
    /// cannot be constructed, for example when the TLS backend cannot be
    /// initialised.
    #[deprecated(note = "use Client::try_new instead")]
    pub fn new(token: Option<SecretString>, cache: CacheHandle) -> Result<Self> {
        Self::try_new(token, cache)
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
    #[must_use]
    const fn token(&self) -> Option<&SecretString> {
        self.token.as_ref()
    }

    /// Adds authentication to an API request when a token is configured.
    pub(crate) fn authenticated(&self, request: RequestBuilder) -> RequestBuilder {
        use secrecy::ExposeSecret as _;

        match self.token() {
            Some(token) => request.bearer_auth(token.expose_secret()),
            None => request,
        }
    }
}

impl Debug for Client {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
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
pub fn discover_token() -> Option<SecretString> {
    for variable in ["REVENDOR_TOKEN", "GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(value) = std::env::var(variable)
            && !value.trim().is_empty()
        {
            return Some(SecretString::from(value));
        }
    }
    let output = Command::new("gh").args(["auth", "token"]).output().ok()?;
    let stdout = Zeroizing::new(output.stdout);
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&stdout).ok()?;
    let token = text.trim();
    if token.is_empty() {
        return None;
    }
    Some(SecretString::from(token.to_owned()))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use revendor_fetch::{CacheHandle, ImmutableCache};
    use secrecy::{ExposeSecret, SecretString};

    use super::Client;
    use crate::error::Result;

    #[test]
    fn with_cache_shares_the_token_and_replaces_the_cache() -> Result<()> {
        let cache = CacheHandle::enabled(Arc::new(ImmutableCache::new()));
        let client = Client::try_new(Some(SecretString::from("secret")), cache)?;
        let uncached = client.with_cache(CacheHandle::disabled());
        assert_eq!(
            uncached.token().map(ExposeSecret::expose_secret),
            Some("secret")
        );
        assert!(
            client.cache.is_enabled(),
            "the original client should keep its enabled cache"
        );
        assert!(
            !uncached.cache.is_enabled(),
            "the replacement handle should be disabled"
        );
        Ok(())
    }

    #[test]
    fn debug_redacts_the_token_on_all_cache_views() -> Result<()> {
        let client = Client::try_new(Some(SecretString::from("secret")), CacheHandle::disabled())?;
        let uncached = client.with_cache(CacheHandle::enabled(Arc::new(ImmutableCache::new())));
        for client in [&client, &uncached] {
            let debug = format!("{client:?}");
            assert!(
                !debug.contains("secret"),
                "debug output leaked the token: {debug}"
            );
            assert!(
                debug.contains("<redacted>"),
                "debug output should mark the token as redacted: {debug}"
            );
        }
        Ok(())
    }
}
