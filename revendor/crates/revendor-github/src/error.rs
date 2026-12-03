//! Errors raised while talking to GitHub and Quay.

use thiserror::Error;

/// Result alias used throughout `revendor-github`.
pub type Result<T> = std::result::Result<T, GithubError>;

/// Errors raised by the GitHub client and publisher.
#[derive(Debug, Error)]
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
    Reqwest(#[source] reqwest::Error),
    /// A response body was not valid JSON.
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// An operation in the domain crate failed.
    #[error(transparent)]
    Core(#[from] revendor_core::CoreError),
    /// A local I/O operation failed.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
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
    Url(#[from] url::ParseError),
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

impl From<reqwest::Error> for GithubError {
    fn from(source: reqwest::Error) -> Self {
        // `reqwest` embeds the request URL in its display output. Asset
        // redirects carry signed query strings, so drop the URL entirely.
        Self::Reqwest(source.without_url())
    }
}

/// Returns `url` without its query string or fragment.
///
/// Signed download URLs and API pagination parameters are not safe to put in
/// logs or error messages, so every URL that reaches an error passes through
/// this function first.
pub(crate) fn sanitize_url(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(mut parsed) => {
            parsed.set_query(None);
            parsed.set_fragment(None);
            parsed.to_string()
        }
        Err(_) => url.split(['?', '#']).next().unwrap_or(url).to_owned(),
    }
}

impl miette::Diagnostic for GithubError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_query_strings_from_urls() {
        assert_eq!(
            sanitize_url("https://api.github.com/repos/a/b/releases?per_page=100&page=2"),
            "https://api.github.com/repos/a/b/releases"
        );
        assert_eq!(
            sanitize_url("https://quay.io/api/v1/repository/a/b/tag/?specificTag=v1.0.0"),
            "https://quay.io/api/v1/repository/a/b/tag/"
        );
        assert_eq!(
            sanitize_url("https://example.invalid/path?signature=secret#fragment"),
            "https://example.invalid/path"
        );
    }

    #[test]
    fn http_errors_do_not_contain_query_strings() {
        let error = GithubError::Http {
            status: 404,
            url: sanitize_url("https://api.github.com/repos/a/b?token=secret"),
        };
        let message = error.to_string();
        assert!(!message.contains("secret"));
        assert!(!message.contains('?'));
    }
}
