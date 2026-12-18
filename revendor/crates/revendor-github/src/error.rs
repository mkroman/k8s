//! Errors raised while talking to GitHub and Quay.

use std::io::Error as IoError;

use reqwest::Error as ReqwestError;
use revendor_core::CoreError;
use revendor_fetch::SourceError;
use serde_json::Error as JsonError;
use thiserror::Error;
use url::{ParseError, Url};

/// Result alias used throughout `revendor-github`.
pub type Result<T> = std::result::Result<T, GithubError>;

/// Errors raised by the GitHub client and publisher.
#[derive(Debug, Error)]
#[must_use]
pub enum GithubError {
    /// GitHub returned a non-success HTTP status.
    #[error("HTTP {status} from {url}")]
    Http {
        /// Status code returned by the server.
        status: u16,
        /// Request URL with query strings and fragments removed.
        url: String,
    },
    /// An HTTP request failed before a complete response was received.
    #[error("HTTP request failed: {0}")]
    Reqwest(#[source] ReqwestError),
    /// A response body was not valid JSON.
    #[error("invalid JSON: {0}")]
    Json(#[from] JsonError),
    /// An operation in the domain crate failed.
    #[error(transparent)]
    Core(#[from] CoreError),
    /// A local I/O operation failed.
    #[error("I/O error: {0}")]
    Io(#[from] IoError),
    /// The shared upstream cache failed.
    #[error("cache error: {0}")]
    Cache(String),
    /// A release does not contain the requested asset.
    #[error("release {tag} has no asset named {asset}")]
    MissingAsset {
        /// Release tag.
        tag: String,
        /// Expected asset name.
        asset: String,
    },
    /// The authenticated user could not be determined.
    #[error("GitHub did not return a user for the configured token")]
    MissingUser,
    /// A redirect pointed at a host that downloads may not use.
    #[error("refusing redirect to untrusted host {host}")]
    UnsafeRedirect {
        /// Host the redirect pointed at.
        host: String,
    },
    /// A redirect used a scheme other than HTTPS.
    #[error("refusing redirect to non-HTTPS host {host}")]
    InsecureRedirect {
        /// Host the redirect pointed at.
        host: String,
    },
    /// A redirect response did not carry a usable `Location` header.
    #[error("redirect response had no usable Location header")]
    MissingLocation,
    /// A release asset download followed too many redirects.
    #[error("release asset download exceeded the redirect limit")]
    TooManyRedirects,
    /// A release asset exceeded the caller's size limit.
    #[error("release asset exceeds the {limit} byte limit")]
    AssetTooLarge {
        /// Maximum number of bytes the caller accepts.
        limit: u64,
    },
    /// A base64 payload could not be decoded.
    #[error("invalid base64 in {context}: {message}")]
    Base64 {
        /// What was being decoded.
        context: String,
        /// Explanation of the problem.
        message: String,
    },
    /// A repository name was not in `owner/name` form.
    #[error("repository {repo} must be in owner/name form")]
    InvalidRepo {
        /// The offending repository name.
        repo: String,
    },
    /// A base URL could not be turned into a hierarchical URL.
    #[error("URL cannot be used as a base: {url}")]
    InvalidBaseUrl {
        /// The offending URL.
        url: String,
    },
    /// A URL could not be parsed.
    #[error("invalid URL: {0}")]
    Url(#[from] ParseError),
    /// A timestamp returned by GitHub could not be parsed.
    #[error("invalid timestamp {value}")]
    Timestamp {
        /// The offending value.
        value: String,
    },
    /// A response did not contain a field the client needs.
    #[error("{context} response is missing {field}")]
    MissingField {
        /// What kind of response was being read.
        context: String,
        /// The field that was absent.
        field: String,
    },
    /// GitHub's GraphQL API returned one or more errors.
    #[error("GitHub GraphQL error: {message}")]
    GraphQl {
        /// Combined GraphQL error messages.
        message: String,
    },
    /// A change set does not record the commit it was planned against.
    #[error("change set has no base commit; re-plan from a default-branch checkout")]
    MissingBase,
    /// The default branch moved between reading and creating a commit.
    #[error("branch {branch} moved while publishing; no commit or branch was created")]
    BranchMoved {
        /// Branch that moved.
        branch: String,
    },
    /// A publish branch exists but has no open pull request.
    #[error("branch {branch} already exists without an open pull request; delete it and retry")]
    BranchExists {
        /// Branch that already exists.
        branch: String,
    },
}

impl From<ReqwestError> for GithubError {
    fn from(source: ReqwestError) -> Self {
        // `reqwest` embeds the request URL in its display output. Asset
        // redirects carry signed query strings, so drop the URL entirely.
        Self::Reqwest(source.without_url())
    }
}

/// Maps the GitHub-specific error surface onto the vendor-neutral one.
///
/// HTTP statuses, request URLs and download limits are kept intact so callers
/// that branch on them keep working through [`SourceClient`](revendor_fetch::SourceClient).
impl From<GithubError> for SourceError {
    fn from(error: GithubError) -> Self {
        match error {
            GithubError::Http { status, url } => Self::Http { status, url },
            GithubError::Reqwest(source) => Self::Network(source.to_string()),
            GithubError::Json(source) => Self::Decode(source.to_string()),
            GithubError::MissingAsset { tag, asset } => {
                Self::NotFound(format!("release {tag} has no asset named {asset}"))
            }
            GithubError::AssetTooLarge { limit } => Self::TooLarge { limit },
            GithubError::Cache(message) => Self::Cache(message),
            GithubError::Base64 { .. }
            | GithubError::Timestamp { .. }
            | GithubError::MissingField { .. } => Self::Decode(error.to_string()),
            other => Self::Other(other.to_string()),
        }
    }
}

/// Returns `url` without its query string or fragment.
///
/// Signed download URLs and API pagination parameters are not safe to put in
/// logs or error messages, so every URL that reaches an error passes through
/// this function first.
#[must_use]
pub(crate) fn sanitize_url(url: &str) -> String {
    Url::parse(url).map_or_else(
        |_| url.split(['?', '#']).next().unwrap_or(url).to_owned(),
        |mut parsed| {
            parsed.set_query(None);
            parsed.set_fragment(None);
            parsed.to_string()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::GithubError;
    use revendor_fetch::SourceError;

    #[test]
    fn strips_query_strings_from_urls() {
        assert_eq!(
            super::sanitize_url("https://api.github.com/repos/a/b/releases?per_page=100&page=2"),
            "https://api.github.com/repos/a/b/releases"
        );
        assert_eq!(
            super::sanitize_url("https://quay.io/api/v1/repository/a/b/tag/?specificTag=v1.0.0"),
            "https://quay.io/api/v1/repository/a/b/tag/"
        );
        assert_eq!(
            super::sanitize_url("https://example.invalid/path?signature=secret#fragment"),
            "https://example.invalid/path"
        );
    }

    #[test]
    fn http_errors_do_not_contain_query_strings() {
        let error = GithubError::Http {
            status: 404,
            url: super::sanitize_url("https://api.github.com/repos/a/b?token=secret"),
        };
        let message = error.to_string();
        assert!(
            !message.contains("secret"),
            "signed query parameters must not leak into {message}"
        );
        assert!(!message.contains('?'), "{message}");
    }

    #[test]
    fn source_errors_keep_http_status_and_url() {
        let error = SourceError::from(GithubError::Http {
            status: 403,
            url: "https://api.github.com/repos/a/b/releases".to_owned(),
        });
        assert!(
            matches!(
                error,
                SourceError::Http { status: 403, url }
                    if url == "https://api.github.com/repos/a/b/releases"
            ),
            "expected the HTTP status and URL to be preserved"
        );
    }

    #[test]
    fn source_errors_keep_the_asset_size_limit() {
        let error = SourceError::from(GithubError::AssetTooLarge { limit: 1024 });
        assert!(
            matches!(error, SourceError::TooLarge { limit: 1024 }),
            "expected the download limit to be preserved"
        );
    }

    #[test]
    fn source_errors_classify_decode_and_cache_failures() {
        let json = serde_json::from_str::<u8>("not json").expect_err("invalid JSON");
        let error = SourceError::from(GithubError::Json(json));
        assert!(
            matches!(error, SourceError::Decode(_)),
            "JSON failures should map to decode errors"
        );

        let error = SourceError::from(GithubError::Cache("disk is full".to_owned()));
        assert!(
            matches!(
                error,
                SourceError::Cache(message) if message == "disk is full"
            ),
            "cache messages should pass through unchanged"
        );

        let error = SourceError::from(GithubError::MissingUser);
        assert!(
            matches!(error, SourceError::Other(_)),
            "untouched GitHub errors should map to Other"
        );
    }
}
