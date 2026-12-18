//! Errors raised while talking to OCI registries.

use std::fmt::{Debug, Formatter, Result as FmtResult};

use reqwest::Error as ReqwestError;
use serde_json::Error as JsonError;
use thiserror::Error;
use url::{ParseError, Url};

/// Result alias used throughout `revendor-registry`.
pub type Result<T> = std::result::Result<T, RegistryError>;

/// Errors raised by the OCI registry client and reference parser.
#[derive(Error)]
#[must_use]
pub enum RegistryError {
    /// A registry repository string was malformed.
    #[error("invalid OCI repository {input:?}: {reason}")]
    InvalidRepository {
        /// Sanitized input that failed to parse.
        input: String,
        /// Why the input was rejected.
        reason: String,
    },
    /// A registry was specified with an insecure or redundant URL scheme.
    #[error(
        "insecure OCI registry {registry:?}: registries must be given without a scheme and use HTTPS"
    )]
    InsecureRegistry {
        /// Sanitized registry input.
        registry: String,
    },
    /// A digest was not of the form `sha256:<64 lowercase hex>`.
    #[error(fmt = display_invalid_digest)]
    InvalidDigest {
        /// Sanitized offending digest value.
        value: String,
    },
    /// An image tag did not match the OCI tag grammar.
    #[error(fmt = display_invalid_tag)]
    InvalidTag {
        /// Sanitized offending tag.
        tag: String,
    },
    /// A client base URL was not a usable HTTPS origin.
    #[error("invalid registry base URL {url:?}: {reason}")]
    InvalidBaseUrl {
        /// Sanitized offending URL.
        url: String,
        /// Why the URL was rejected.
        reason: String,
    },
    /// A registry endpoint returned a non-success status.
    #[error("registry returned HTTP {status} for {repository} at {url}")]
    Http {
        /// Status code returned by the registry.
        status: u16,
        /// Repository name, for example `library/nginx`.
        repository: String,
        /// Request URL with credentials, query strings and fragments removed.
        url: String,
    },
    /// A registry endpoint returned `404 Not Found`.
    #[error("registry resource not found for {repository} at {url}")]
    NotFound {
        /// Repository name, for example `library/nginx`.
        repository: String,
        /// Request URL with credentials, query strings and fragments removed.
        url: String,
    },
    /// A registry endpoint returned `429 Too Many Requests`.
    #[error("registry rate limited request for {repository} at {url}")]
    RateLimited {
        /// Repository name, for example `library/nginx`.
        repository: String,
        /// Numeric `Retry-After` delay in seconds, when the registry sent one.
        /// HTTP-date values are currently ignored.
        retry_after: Option<u64>,
        /// Request URL with credentials, query strings and fragments removed.
        url: String,
    },
    /// A registry rejected authentication or authorization.
    #[error("registry denied access to {repository} in {registry} (HTTP {status})")]
    AccessDenied {
        /// Status code returned by the registry or token endpoint.
        status: u16,
        /// Registry host the request was sent to.
        registry: String,
        /// Repository name, for example `library/nginx`.
        repository: String,
    },
    /// A registry authentication challenge was missing or malformed.
    #[error("unusable registry authentication challenge for {repository}: {reason}")]
    AuthChallenge {
        /// Repository name, for example `library/nginx`.
        repository: String,
        /// Why the challenge could not be used.
        reason: String,
    },
    /// A token response did not contain a token.
    #[error("registry token response from {url} did not include a token")]
    MissingToken {
        /// Token endpoint URL with credentials, query strings and fragments removed.
        url: String,
    },
    /// A manifest digest header or requested digest disagreed with the body.
    #[error(
        "manifest digest mismatch for {repository}:{reference}: expected {expected}, got {actual}"
    )]
    DigestMismatch {
        /// Repository name, for example `library/nginx`.
        repository: String,
        /// Tag or digest reference that was resolved.
        reference: String,
        /// Digest the response header or caller expected.
        expected: String,
        /// Digest computed from the manifest body.
        actual: String,
    },
    /// A `Docker-Content-Digest` header was not a valid OCI digest.
    #[error("invalid Docker-Content-Digest header for {repository}:{reference}: {value:?}")]
    InvalidDigestHeader {
        /// Repository name, for example `library/nginx`.
        repository: String,
        /// Tag or digest reference that was resolved.
        reference: String,
        /// Sanitized offending header value.
        value: String,
    },
    /// A pagination `Link` header was malformed or pointed at an untrusted origin.
    #[error("invalid pagination Link header for {repository}: {reason}")]
    PaginationLink {
        /// Repository name, for example `library/nginx`.
        repository: String,
        /// Why the link was rejected.
        reason: String,
    },
    /// A tag listing response was malformed.
    #[error("malformed tag list response for {repository}: {reason}")]
    MalformedTagList {
        /// Repository name, for example `library/nginx`.
        repository: String,
        /// Why the tag list was rejected.
        reason: String,
    },
    /// A tag listing response named a different repository than requested.
    #[error(fmt = display_tag_list_name_mismatch)]
    TagListNameMismatch {
        /// Repository name that was requested.
        expected: String,
        /// Sanitized repository name returned by the registry.
        actual: String,
    },
    /// A response body exceeded the client's size limit.
    #[error("registry {resource} exceeds the {limit} byte limit")]
    ResponseTooLarge {
        /// What was being read, for example `manifest`.
        resource: String,
        /// Maximum number of bytes the client accepts.
        limit: u64,
    },
    /// A response body was not valid JSON.
    #[error("invalid JSON response for {repository}: {source}")]
    Json {
        /// Repository name, for example `library/nginx`.
        repository: String,
        /// Underlying JSON decode error.
        #[source]
        source: JsonError,
    },
    /// An HTTP request failed before a complete response was received.
    #[error("HTTP request failed: {0}")]
    Reqwest(#[source] ReqwestError),
    /// A URL could not be parsed.
    #[error("invalid URL: {0}")]
    Url(#[from] ParseError),
}

impl Debug for RegistryError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        match self {
            Self::InvalidRepository { .. }
            | Self::InsecureRegistry { .. }
            | Self::InvalidDigest { .. }
            | Self::InvalidTag { .. }
            | Self::InvalidBaseUrl { .. }
            | Self::AuthChallenge { .. }
            | Self::MissingToken { .. }
            | Self::DigestMismatch { .. }
            | Self::InvalidDigestHeader { .. }
            | Self::PaginationLink { .. }
            | Self::MalformedTagList { .. }
            | Self::TagListNameMismatch { .. }
            | Self::ResponseTooLarge { .. }
            | Self::Json { .. } => debug_validation_error(self, formatter),
            Self::Http { .. }
            | Self::NotFound { .. }
            | Self::RateLimited { .. }
            | Self::AccessDenied { .. }
            | Self::Reqwest(_)
            | Self::Url(_) => debug_transport_error(self, formatter),
        }
    }
}

fn debug_validation_error(error: &RegistryError, formatter: &mut Formatter<'_>) -> FmtResult {
    match error {
        RegistryError::InvalidRepository { input, reason } => formatter
            .debug_struct("InvalidRepository")
            .field("input", &sanitize_value(input))
            .field("reason", reason)
            .finish(),
        RegistryError::InsecureRegistry { registry } => formatter
            .debug_struct("InsecureRegistry")
            .field("registry", &sanitize_value(registry))
            .finish(),
        RegistryError::InvalidDigest { value } => formatter
            .debug_struct("InvalidDigest")
            .field("value", &sanitize_value(value))
            .finish(),
        RegistryError::InvalidTag { tag } => formatter
            .debug_struct("InvalidTag")
            .field("tag", &sanitize_value(tag))
            .finish(),
        RegistryError::InvalidBaseUrl { url, reason } => formatter
            .debug_struct("InvalidBaseUrl")
            .field("url", &sanitize_url(url))
            .field("reason", reason)
            .finish(),
        RegistryError::AuthChallenge { repository, reason } => formatter
            .debug_struct("AuthChallenge")
            .field("repository", repository)
            .field("reason", reason)
            .finish(),
        RegistryError::MissingToken { url } => formatter
            .debug_struct("MissingToken")
            .field("url", &sanitize_url(url))
            .finish(),
        RegistryError::DigestMismatch {
            repository,
            reference,
            expected,
            actual,
        } => formatter
            .debug_struct("DigestMismatch")
            .field("repository", repository)
            .field("reference", &sanitize_value(reference))
            .field("expected", expected)
            .field("actual", actual)
            .finish(),
        RegistryError::InvalidDigestHeader {
            repository,
            reference,
            value,
        } => formatter
            .debug_struct("InvalidDigestHeader")
            .field("repository", repository)
            .field("reference", &sanitize_value(reference))
            .field("value", &sanitize_value(value))
            .finish(),
        RegistryError::PaginationLink { repository, reason } => formatter
            .debug_struct("PaginationLink")
            .field("repository", repository)
            .field("reason", reason)
            .finish(),
        RegistryError::MalformedTagList { repository, reason } => formatter
            .debug_struct("MalformedTagList")
            .field("repository", repository)
            .field("reason", reason)
            .finish(),
        RegistryError::TagListNameMismatch { expected, actual } => formatter
            .debug_struct("TagListNameMismatch")
            .field("expected", expected)
            .field("actual", &sanitize_value(actual))
            .finish(),
        RegistryError::ResponseTooLarge { resource, limit } => formatter
            .debug_struct("ResponseTooLarge")
            .field("resource", resource)
            .field("limit", limit)
            .finish(),
        RegistryError::Json { repository, source } => formatter
            .debug_struct("Json")
            .field("repository", repository)
            .field("source", source)
            .finish(),
        _ => formatter
            .debug_struct("RegistryError")
            .finish_non_exhaustive(),
    }
}

fn debug_transport_error(error: &RegistryError, formatter: &mut Formatter<'_>) -> FmtResult {
    match error {
        RegistryError::Http {
            status,
            repository,
            url,
        } => formatter
            .debug_struct("Http")
            .field("status", status)
            .field("repository", repository)
            .field("url", &sanitize_url(url))
            .finish(),
        RegistryError::NotFound { repository, url } => formatter
            .debug_struct("NotFound")
            .field("repository", repository)
            .field("url", &sanitize_url(url))
            .finish(),
        RegistryError::RateLimited {
            repository,
            retry_after,
            url,
        } => formatter
            .debug_struct("RateLimited")
            .field("repository", repository)
            .field("retry_after", retry_after)
            .field("url", &sanitize_url(url))
            .finish(),
        RegistryError::AccessDenied {
            status,
            registry,
            repository,
        } => formatter
            .debug_struct("AccessDenied")
            .field("status", status)
            .field("registry", registry)
            .field("repository", repository)
            .finish(),
        RegistryError::Reqwest(source) => formatter.debug_tuple("Reqwest").field(source).finish(),
        RegistryError::Url(source) => formatter.debug_tuple("Url").field(source).finish(),
        _ => formatter
            .debug_struct("RegistryError")
            .finish_non_exhaustive(),
    }
}

fn display_invalid_digest(value: &str, formatter: &mut Formatter<'_>) -> FmtResult {
    write!(
        formatter,
        "invalid OCI digest {:?}: expected sha256:<64 lowercase hex>",
        sanitize_value(value)
    )
}

fn display_invalid_tag(tag: &str, formatter: &mut Formatter<'_>) -> FmtResult {
    write!(formatter, "invalid OCI tag {:?}", sanitize_value(tag))
}

fn display_tag_list_name_mismatch(
    expected: &str,
    actual: &str,
    formatter: &mut Formatter<'_>,
) -> FmtResult {
    write!(
        formatter,
        "tag list for {expected} named unexpected repository {:?}",
        sanitize_value(actual)
    )
}

/// Maximum number of characters retained from untrusted values in errors.
const MAX_VALUE_CHARS: usize = 96;

/// Sanitizes a caller- or server-provided value for error messages and debug
/// output.
///
/// Credential-like `userinfo@` prefixes, query strings, fragments, control
/// characters and excessive length are removed so secrets such as
/// `user:secret@host/repo` never reach logs or errors verbatim.
#[must_use]
pub(crate) fn sanitize_value(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let without_suffix = cleaned.split(['?', '#']).next().unwrap_or_default();
    let redacted = without_suffix
        .rsplit_once('@')
        .map_or(without_suffix, |(_, host)| host);
    let mut bounded = String::new();
    let mut characters = redacted.chars();
    for _ in 0..MAX_VALUE_CHARS {
        let Some(character) = characters.next() else {
            return bounded;
        };
        bounded.push(character);
    }
    if characters.next().is_some() {
        bounded.push_str("...");
    }
    bounded
}

impl From<ReqwestError> for RegistryError {
    fn from(source: ReqwestError) -> Self {
        // `reqwest` embeds the request URL in its display output. Token
        // endpoints can carry challenge parameters and base URLs may be
        // reconfigured by callers, so drop the URL entirely.
        Self::Reqwest(source.without_url())
    }
}

/// Returns `url` without credentials, query string or fragment.
///
/// Bearer challenges, pagination cursors and accidental embedded credentials
/// must not reach logs or error messages, so every URL included in an error
/// passes through this function first.
#[must_use]
pub(crate) fn sanitize_url(url: &str) -> String {
    if url.contains("://")
        && let Ok(mut parsed) = Url::parse(url)
        && parsed.host_str().is_some()
    {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
        parsed.set_query(None);
        parsed.set_fragment(None);
        return parsed.to_string();
    }
    sanitize_unparsed(url)
}

/// Best-effort redaction for strings that are not valid URLs.
#[must_use]
fn sanitize_unparsed(input: &str) -> String {
    let without_fragment = input.split('#').next().unwrap_or(input);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    if let Some((scheme, rest)) = without_query.split_once("://") {
        let scheme = scheme.rsplit_once('@').map_or(scheme, |(_, scheme)| scheme);
        let host = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
        format!("{scheme}://{host}")
    } else {
        without_query
            .rsplit_once('@')
            .map_or(without_query, |(_, host)| host)
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::RegistryError;

    #[test]
    fn strips_credentials_query_and_fragment_from_urls() {
        assert_eq!(
            super::sanitize_url("https://user:secret@example.com/v2/?token=secret#frag"),
            "https://example.com/v2/"
        );
        assert_eq!(
            super::sanitize_url("https://registry.example/v2/library/nginx/tags/list?n=100&last=a"),
            "https://registry.example/v2/library/nginx/tags/list"
        );
        assert_eq!(
            super::sanitize_url("https://example.invalid/path?signature=secret"),
            "https://example.invalid/path"
        );
    }

    #[test]
    fn redacts_unparseable_inputs() {
        assert_eq!(
            super::sanitize_url("http://user:secret@example.com/v2?x=1"),
            "http://example.com/v2"
        );
        assert_eq!(
            super::sanitize_url("user:secret@registry.example/repo"),
            "registry.example/repo"
        );
        assert_eq!(
            super::sanitize_url("user:secret@https://registry.example/repo"),
            "https://registry.example/repo"
        );
    }

    #[test]
    fn sanitizes_values_and_bounds_length() {
        assert_eq!(
            super::sanitize_value("user:secret@registry.example/repo?token=secret#frag"),
            "registry.example/repo"
        );
        assert_eq!(super::sanitize_value("sha256:abc"), "sha256:abc");
        let long = "a".repeat(200);
        let sanitized = super::sanitize_value(&long);
        assert_eq!(sanitized.chars().count(), 99);
        assert!(
            sanitized.ends_with("..."),
            "sanitized value should end with an ellipsis: {sanitized}"
        );
    }

    #[test]
    fn errors_never_include_tokens_or_credentials() {
        let error = RegistryError::Http {
            status: 500,
            repository: "library/nginx".to_owned(),
            url: super::sanitize_url("https://user:secret@example.com/v2?token=secret"),
        };
        let message = error.to_string();
        assert!(!message.contains("secret"), "{message}");
        assert!(!message.contains('?'), "{message}");
        assert!(!message.contains('@'), "{message}");
    }

    #[test]
    fn redacts_digest_and_tag_errors_in_display_and_debug() {
        for error in [
            RegistryError::InvalidDigest {
                value: "user:secret@registry.example/repo?token=secret".to_owned(),
            },
            RegistryError::InvalidTag {
                tag: "user:secret@registry.example/repo?token=secret".to_owned(),
            },
        ] {
            for rendered in [error.to_string(), format!("{error:?}")] {
                assert!(!rendered.contains("secret"), "{rendered}");
                assert!(!rendered.contains("user"), "{rendered}");
                assert!(!rendered.contains('@'), "{rendered}");
                assert!(!rendered.contains('?'), "{rendered}");
            }
        }
    }
}
