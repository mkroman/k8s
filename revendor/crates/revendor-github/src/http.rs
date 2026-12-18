//! Shared authenticated HTTP plumbing and URL construction helpers.

use std::time::Duration;

use reqwest::header::{ACCEPT, CONTENT_TYPE, RETRY_AFTER};
use reqwest::{Method, Response};
use serde::de::DeserializeOwned;
use serde_json::Value;
use url::Url;

use crate::client::Client;
use crate::error::{self, GithubError, Result};

/// Base URL of the GitHub API.
pub(crate) const API: &str = "https://api.github.com";

/// Accept header that asks the GitHub API for its stable JSON representation.
pub(crate) const JSON_ACCEPT: &str = "application/vnd.github+json";

/// Maximum delay honoured from a `Retry-After` header.
const MAX_RETRY_SECONDS: u64 = 5;

/// Whether a request should carry the configured token.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Auth {
    /// Send the bearer token when one is configured.
    Token,
    /// Send no credentials.
    Anonymous,
}

/// Splits an `owner/name` repository string.
pub(crate) fn repo_parts(repo: &str) -> Result<(&str, &str)> {
    match repo.split_once('/') {
        Some((owner, name)) if !owner.is_empty() && !name.is_empty() && !name.contains('/') => {
            Ok((owner, name))
        }
        _ => Err(GithubError::InvalidRepo {
            repo: repo.to_owned(),
        }),
    }
}

/// Builds a URL from a base and literal, percent-encoded path segments.
pub(crate) fn endpoint(base: &str, segments: &[&str]) -> Result<String> {
    let mut url = Url::parse(base)?;
    {
        let mut path = url
            .path_segments_mut()
            .map_err(|()| GithubError::InvalidBaseUrl {
                url: base.to_owned(),
            })?;
        path.clear();
        for segment in segments {
            path.push(segment);
        }
    }
    Ok(url.to_string())
}

/// Appends query parameters to a URL.
pub(crate) fn with_query(url: &str, pairs: &[(&str, &str)]) -> Result<String> {
    let mut parsed = Url::parse(url)?;
    {
        let mut query = parsed.query_pairs_mut();
        for (key, value) in pairs {
            query.append_pair(key, value);
        }
    }
    Ok(parsed.to_string())
}

/// Builds an API URL below `/repos/{owner}/{name}`.
pub(crate) fn repo_endpoint(repo: &str, suffix: &[&str]) -> Result<String> {
    let (owner, name) = repo_parts(repo)?;
    let mut segments = vec!["repos", owner, name];
    segments.extend_from_slice(suffix);
    endpoint(API, &segments)
}

/// Builds an API URL for a git ref whose remaining path may contain slashes.
pub(crate) fn git_ref_endpoint(repo: &str, prefix: &[&str], reference: &str) -> Result<String> {
    let mut suffix: Vec<&str> = prefix.to_vec();
    suffix.extend(reference.split('/').filter(|part| !part.is_empty()));
    repo_endpoint(repo, &suffix)
}

impl Client {
    /// Sends a request once and retries once when the server asks it to.
    ///
    /// The retry is bounded by [`MAX_RETRY_SECONDS`] and only happens when a
    /// 403, 429, or 5xx response carries a numeric `Retry-After` header.
    pub(crate) async fn send_raw(
        &self,
        method: Method,
        url: &str,
        accept: &str,
        body: Option<&[u8]>,
        auth: Auth,
    ) -> Result<Response> {
        let mut retried = false;
        loop {
            let mut request = self
                .http
                .request(method.clone(), url)
                .header(ACCEPT, accept);
            if auth == Auth::Token {
                request = self.authenticated(request);
            }
            if let Some(bytes) = body {
                request = request
                    .header(CONTENT_TYPE, "application/json")
                    .body(bytes.to_vec());
            }
            let response = request.send().await?;
            if retried {
                return Ok(response);
            }
            let Some(delay) = retry_delay(&response) else {
                return Ok(response);
            };
            tracing::debug!(
                status = response.status().as_u16(),
                delay_secs = delay.as_secs(),
                "retrying GitHub request after a transient status"
            );
            drop(response);
            tokio::time::sleep(delay).await;
            retried = true;
        }
    }

    /// Sends an authenticated API request and rejects non-success statuses.
    pub(crate) async fn send_api(
        &self,
        method: Method,
        url: &str,
        body: Option<&[u8]>,
    ) -> Result<Response> {
        let response = self
            .send_raw(method, url, JSON_ACCEPT, body, Auth::Token)
            .await?;
        let status = response.status();
        if status.is_success() {
            Ok(response)
        } else {
            Err(GithubError::Http {
                status: status.as_u16(),
                url: error::sanitize_url(url),
            })
        }
    }

    /// Performs an authenticated JSON request.
    pub(crate) async fn request_json<T: DeserializeOwned>(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> Result<T> {
        let encoded = body.map(serde_json::to_vec).transpose()?;
        let response = self.send_api(method, url, encoded.as_deref()).await?;
        let bytes = response.bytes().await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// Performs an authenticated JSON `GET`.
    pub(crate) async fn get_json<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        self.request_json(Method::GET, url, None).await
    }

    /// Performs an authenticated `GET` and returns the raw body.
    pub(crate) async fn get_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let response = self.send_api(Method::GET, url, None).await?;
        Ok(response.bytes().await?.to_vec())
    }
}

/// Returns the bounded retry delay requested by a response, if any.
#[must_use]
fn retry_delay(response: &Response) -> Option<Duration> {
    let status = response.status();
    if status.as_u16() != 403 && status.as_u16() != 429 && !status.is_server_error() {
        return None;
    }
    let value = response.headers().get(RETRY_AFTER)?.to_str().ok()?;
    let seconds: u64 = value.trim().parse().ok()?;
    Some(Duration::from_secs(seconds.min(MAX_RETRY_SECONDS)))
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use crate::error::GithubError;

    #[test]
    fn builds_encoded_api_urls() -> Result<(), Box<dyn Error>> {
        assert_eq!(
            super::repo_endpoint("owner/name", &["releases"])?,
            "https://api.github.com/repos/owner/name/releases"
        );
        assert_eq!(
            super::with_query(
                &super::repo_endpoint("owner/name", &["releases"])?,
                &[("per_page", "100"), ("page", "2")],
            )?,
            "https://api.github.com/repos/owner/name/releases?per_page=100&page=2"
        );
        assert_eq!(
            super::git_ref_endpoint("owner/name", &["git", "ref", "heads"], "vendor/demo")?,
            "https://api.github.com/repos/owner/name/git/ref/heads/vendor/demo"
        );
        assert_eq!(
            super::endpoint(
                "https://quay.io",
                &["api", "v1", "repository", "owner", "name", "tag", ""],
            )?,
            "https://quay.io/api/v1/repository/owner/name/tag/"
        );
        Ok(())
    }

    #[test]
    fn rejects_malformed_repository_names() {
        assert!(
            matches!(
                super::repo_parts("owner"),
                Err(GithubError::InvalidRepo { .. })
            ),
            "a repository without a name must be rejected"
        );
        assert!(
            matches!(
                super::repo_parts("owner/name/extra"),
                Err(GithubError::InvalidRepo { .. })
            ),
            "a repository with extra path segments must be rejected"
        );
        assert!(
            matches!(
                super::repo_parts("/name"),
                Err(GithubError::InvalidRepo { .. })
            ),
            "a repository with an empty owner must be rejected"
        );
        assert!(
            super::repo_parts("owner/name").is_ok(),
            "a valid owner/name repository must be accepted"
        );
    }
}
