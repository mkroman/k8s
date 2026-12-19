//! The OCI Distribution v2 registry client.

use std::collections::HashMap;
use std::fmt::{Debug, Formatter, Result as FmtResult};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap};
use reqwest::redirect::Policy;
use reqwest::{Client as ReqwestClient, Response, StatusCode};
use secrecy::SecretString;
use serde::Deserialize;
use tokio::sync::Mutex;
use url::Url;

use crate::auth::{self, BearerChallenge};
use crate::error::{self, RegistryError, Result};
use crate::http;
use crate::types::{self, OciDigest, RegistryRepository, ResolvedManifest, TagList};

/// User agent sent with every registry request.
const USER_AGENT: &str = concat!("revendor/", env!("CARGO_PKG_VERSION"));

/// Overall timeout applied to each HTTP request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Page size requested from `/tags/list`.
const TAG_PAGE_SIZE: &str = "100";

/// Accept header for the tag listing endpoint.
const TAGS_ACCEPT: &str = "application/json";

/// Accept header listing manifest and image index media types.
const MANIFEST_ACCEPT: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";

/// Maximum manifest body size accepted by the client.
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;

/// Maximum tag listing page size accepted by the client.
const MAX_TAGS_BYTES: u64 = 4 * 1024 * 1024;

/// Maximum token response body size accepted by the client.
const MAX_TOKEN_BYTES: u64 = 64 * 1024;

/// Header carrying the registry-computed manifest digest.
const DOCKER_CONTENT_DIGEST: &str = "docker-content-digest";

/// A client for OCI Distribution v2 registries.
///
/// The client reads repository tags and resolves tags or digests to manifest
/// digests. It never downloads image layers or blobs. Requests are sent over
/// HTTPS using the repository's canonical registry host, or over the base URL
/// configured with [`RegistryClient::try_new_with_base_url`] (intended for
/// local test servers). Automatic redirects are disabled.
///
/// Public requests start anonymously. When a registry replies with `401` and a
/// `Bearer` challenge, the client fetches a token from the challenge's realm,
/// caches it for the client's lifetime keyed by challenge realm, service and
/// scope, and retries the request once. Concurrent refreshes for the same key
/// are serialized so the token endpoint is not stampeded. Optional basic
/// credentials can be configured with [`RegistryClient::with_basic_auth`] and
/// are only sent to the token endpoint.
///
/// Challenge `realm` URLs are trusted as provided by the registry. A
/// malicious or compromised registry can direct token requests, including
/// configured basic credentials, to any HTTPS host, so only use this client
/// with registries you trust.
#[derive(Clone)]
pub struct RegistryClient {
    http: ReqwestClient,
    base_override: Option<Url>,
    credentials: Option<Credentials>,
    tokens: TokenCache,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<RegistryClient>();
};

/// Cache key for a bearer token.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TokenKey {
    realm: String,
    service: Option<String>,
    scope: String,
}

impl TokenKey {
    #[must_use]
    fn from_challenge(challenge: &BearerChallenge, scope: &str) -> Self {
        Self {
            realm: challenge.realm.clone(),
            service: challenge.service.clone(),
            scope: scope.to_owned(),
        }
    }
}

/// Cache key linking a registry request scope to its challenge token key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RouteKey {
    registry: String,
    scope: String,
}

/// A cached bearer token with a non-secret generation identifier.
///
/// Generations let stale-token refresh logic compare cached entries without
/// exposing the secret token value outside request header construction.
#[derive(Clone)]
struct CachedToken {
    generation: u64,
    value: SecretString,
}

/// Shared bearer-token cache with per-key refresh serialization.
#[derive(Clone, Default)]
struct TokenCache {
    tokens: Arc<Mutex<HashMap<TokenKey, CachedToken>>>,
    routes: Arc<Mutex<HashMap<RouteKey, TokenKey>>>,
    refresh_locks: Arc<Mutex<HashMap<TokenKey, Arc<Mutex<()>>>>>,
    next_generation: Arc<AtomicU64>,
}

impl TokenCache {
    #[must_use]
    fn new() -> Self {
        Self::default()
    }

    async fn cached(&self, registry: &str, scope: &str) -> Option<CachedToken> {
        let route_key = RouteKey {
            registry: registry.to_owned(),
            scope: scope.to_owned(),
        };
        let token_key = self.routes.lock().await.get(&route_key).cloned()?;
        self.tokens.lock().await.get(&token_key).cloned()
    }

    async fn remember_route(&self, registry: &str, scope: &str, key: TokenKey) {
        let route_key = RouteKey {
            registry: registry.to_owned(),
            scope: scope.to_owned(),
        };
        let stale = {
            let mut routes = self.routes.lock().await;
            let previous = routes.insert(route_key, key.clone());
            let stale = match previous {
                Some(previous) if previous != key => {
                    let still_used = routes.values().any(|current| current == &previous);
                    (!still_used).then_some(previous)
                }
                _ => None,
            };
            drop(routes);
            stale
        };
        if let Some(stale) = stale {
            self.tokens.lock().await.remove(&stale);
        }
    }

    async fn key_lock(&self, key: &TokenKey) -> Arc<Mutex<()>> {
        let mut locks = self.refresh_locks.lock().await;
        Arc::clone(
            locks
                .entry(key.clone())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    #[must_use]
    async fn get(&self, key: &TokenKey) -> Option<CachedToken> {
        self.tokens.lock().await.get(key).cloned()
    }

    async fn insert(&self, key: TokenKey, token: SecretString) -> CachedToken {
        let token = CachedToken {
            generation: self.next_generation.fetch_add(1, Ordering::Relaxed),
            value: token,
        };
        self.tokens.lock().await.insert(key, token.clone());
        token
    }
}

/// Optional basic-auth credentials for token endpoints.
#[derive(Clone)]
struct Credentials {
    username: SecretString,
    password: SecretString,
}

impl Debug for Credentials {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        formatter
            .debug_struct("Credentials")
            .field("username", &"<redacted>")
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Raw tag listing response body.
#[derive(Deserialize)]
struct RawTagList {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
}

/// Raw token endpoint response body.
///
/// Deserialization goes directly into [`SecretString`] values so neither token
/// field is materialized as an unwrapped `String`.
#[derive(Deserialize)]
struct RawTokenResponse {
    #[serde(default)]
    token: Option<SecretString>,
    #[serde(default)]
    access_token: Option<SecretString>,
}

/// Raw manifest fields the client reads for media type fallback.
#[derive(Deserialize)]
struct RawManifest {
    #[serde(rename = "mediaType", default)]
    media_type: Option<String>,
}

impl RegistryClient {
    /// Builds a client using each repository's own registry over HTTPS.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when the HTTP client cannot be constructed,
    /// for example when the TLS backend cannot be initialised.
    pub fn try_new() -> Result<Self> {
        Self::build(None)
    }

    /// Builds a client using each repository's own registry over HTTPS, kept
    /// for backwards compatibility.
    ///
    /// Prefer [`RegistryClient::try_new`].
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when the HTTP client cannot be constructed,
    /// for example when the TLS backend cannot be initialised.
    #[deprecated(note = "use RegistryClient::try_new instead")]
    pub fn new() -> Result<Self> {
        Self::try_new()
    }

    /// Builds a client that sends every request to `base_url`.
    ///
    /// This is primarily useful for local test servers. The base URL must be
    /// an HTTPS origin without a path, or a plain HTTP origin on a loopback
    /// host.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when `base_url` is invalid or the HTTP client
    /// cannot be constructed.
    pub fn try_new_with_base_url(base_url: &str) -> Result<Self> {
        let url = http::parse_base_url(base_url)?;
        Self::build(Some(url))
    }

    /// Builds a client that sends every request to `base_url`, kept for
    /// backwards compatibility.
    ///
    /// Prefer [`RegistryClient::try_new_with_base_url`].
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when `base_url` is invalid or the HTTP client
    /// cannot be constructed.
    #[deprecated(note = "use RegistryClient::try_new_with_base_url instead")]
    pub fn with_base_url(base_url: impl Into<String>) -> Result<Self> {
        let base_url: String = base_url.into();
        Self::try_new_with_base_url(&base_url)
    }

    /// Builds a client with a fixed HTTP configuration.
    fn build(base_override: Option<Url>) -> Result<Self> {
        let http = ReqwestClient::builder()
            .user_agent(USER_AGENT)
            .redirect(Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self {
            http,
            base_override,
            credentials: None,
            tokens: TokenCache::new(),
        })
    }

    /// Configures basic-auth credentials for token endpoint requests.
    ///
    /// The credentials are sent only to the token realm from a registry's
    /// `Bearer` challenge, never to the registry itself, and are redacted from
    /// debug output and errors. Because the challenge realm is trusted, a
    /// malicious registry could direct these credentials to another HTTPS
    /// host; only use them with registries you trust.
    #[must_use]
    pub fn with_basic_auth(
        mut self,
        username: impl Into<SecretString>,
        password: impl Into<SecretString>,
    ) -> Self {
        self.credentials = Some(Credentials {
            username: username.into(),
            password: password.into(),
        });
        self
    }

    /// Lists repository tags, following `Link: rel="next"` pagination up to
    /// `max_pages` pages.
    ///
    /// Each page requests 100 tags. Tags are returned in server
    /// order without sorting or deduplication. When the page cap is reached
    /// while the server still advertises a next page, the returned
    /// [`TagList::complete`] is `false`; the list is then incomplete and
    /// callers must fail closed rather than treating it as exhaustive. A
    /// `max_pages` of zero makes no requests and returns an incomplete empty
    /// list.
    ///
    /// Responses are validated fail closed: every page must contain a `tags`
    /// JSON array (an empty array is allowed), each tag must match the OCI tag
    /// grammar, and a `name` field when present must equal the requested
    /// repository. A missing or `null` `tags` field, an invalid tag or a name
    /// mismatch returns a typed error instead of an empty or partial list.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when authentication fails, the registry
    /// returns an error status (including typed not-found and rate-limited
    /// errors), a pagination link is malformed or leaves the configured
    /// registry origin, a response body is invalid JSON, has a missing or
    /// malformed tag list, names a different repository, contains an invalid
    /// tag or exceeds the size limit, or a network request fails.
    pub async fn list_tags(
        &self,
        repository: &RegistryRepository,
        max_pages: usize,
    ) -> Result<TagList> {
        if max_pages == 0 {
            return Ok(TagList {
                tags: Vec::new(),
                complete: false,
            });
        }
        let base = self.base_url_for(repository)?;
        let mut url = http::endpoint(
            &base,
            repository.repository(),
            &["tags", "list"],
            &[("n", TAG_PAGE_SIZE)],
        )?;
        let mut tags = Vec::new();
        let mut pages = 0usize;
        loop {
            let response = self.get_with_auth(repository, &url, TAGS_ACCEPT).await?;
            check_status(&response, repository, &url)?;
            let next = http::next_link(response.headers(), &url, &base, repository.repository())?;
            let body = read_limited_body(response, MAX_TAGS_BYTES, "tag list response").await?;
            let parsed: RawTagList =
                serde_json::from_slice(&body).map_err(|source| RegistryError::Json {
                    repository: repository.repository().to_owned(),
                    source,
                })?;
            if let Some(name) = parsed.name.as_deref()
                && name != repository.repository()
            {
                return Err(RegistryError::TagListNameMismatch {
                    expected: repository.repository().to_owned(),
                    actual: error::sanitize_value(name),
                });
            }
            let page_tags = parsed.tags.ok_or_else(|| RegistryError::MalformedTagList {
                repository: repository.repository().to_owned(),
                reason: "response did not include a tags array".to_owned(),
            })?;
            for tag in &page_tags {
                types::validate_tag(tag)?;
            }
            tags.extend(page_tags);
            pages = pages.saturating_add(1);
            match next {
                Some(_) if pages >= max_pages => {
                    return Ok(TagList {
                        tags,
                        complete: false,
                    });
                }
                Some(next_url) => url = next_url,
                None => {
                    return Ok(TagList {
                        tags,
                        complete: true,
                    });
                }
            }
        }
    }

    /// Resolves a tag to its manifest digest without downloading layers.
    ///
    /// The manifest is fetched with a `GET` bounded to 4 MiB,
    /// hashed with SHA-256, and checked against `Docker-Content-Digest` when
    /// the registry sends that header. The returned digest is always the
    /// computed digest of the manifest body.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when the tag is invalid, authentication
    /// fails, the manifest is missing or another error status is returned, a
    /// digest header is invalid or disagrees with the body, the response body
    /// exceeds the size limit or is not valid JSON, or a network request fails.
    pub async fn resolve_tag(
        &self,
        repository: &RegistryRepository,
        tag: &str,
    ) -> Result<ResolvedManifest> {
        types::validate_tag(tag)?;
        self.resolve_manifest(repository, tag, None).await
    }

    /// Resolves a digest reference and verifies the returned manifest body
    /// matches that digest.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when authentication fails, the manifest is
    /// missing or another error status is returned, a digest header is invalid
    /// or disagrees with the body or requested digest, the response body
    /// exceeds the size limit or is not valid JSON, or a network request fails.
    pub async fn resolve_digest(
        &self,
        repository: &RegistryRepository,
        digest: &OciDigest,
    ) -> Result<ResolvedManifest> {
        self.resolve_manifest(repository, digest.as_str(), Some(digest))
            .await
    }

    /// Resolves either a digest reference or a tag to a manifest digest.
    ///
    /// References containing `:` or `@` are validated as SHA-256 digests;
    /// other references are validated as tags.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when the reference is not a valid digest or
    /// tag, or when [`RegistryClient::resolve_digest`] or
    /// [`RegistryClient::resolve_tag`] fails.
    pub async fn resolve_reference(
        &self,
        repository: &RegistryRepository,
        reference: &str,
    ) -> Result<ResolvedManifest> {
        if reference.contains(':') || reference.contains('@') {
            let digest = OciDigest::parse(reference)?;
            self.resolve_digest(repository, &digest).await
        } else {
            self.resolve_tag(repository, reference).await
        }
    }

    /// Builds the base origin for a repository.
    fn base_url_for(&self, repository: &RegistryRepository) -> Result<Url> {
        if let Some(base) = &self.base_override {
            return Ok(base.clone());
        }
        let value = format!("https://{}/", repository.registry());
        Url::parse(&value).map_err(|_| RegistryError::InvalidBaseUrl {
            url: error::sanitize_url(&value),
            reason: "registry cannot be used as an HTTPS URL".to_owned(),
        })
    }

    /// Fetches and verifies a manifest response.
    async fn resolve_manifest(
        &self,
        repository: &RegistryRepository,
        reference: &str,
        expected_digest: Option<&OciDigest>,
    ) -> Result<ResolvedManifest> {
        let base = self.base_url_for(repository)?;
        let url = http::endpoint(
            &base,
            repository.repository(),
            &["manifests", reference],
            &[],
        )?;
        let response = self
            .get_with_auth(repository, &url, MANIFEST_ACCEPT)
            .await?;
        check_status(&response, repository, &url)?;
        let header_digest = digest_header(&response, repository, reference)?;
        let header_media_type = response_media_type(response.headers());
        let body = read_limited_body(response, MAX_MANIFEST_BYTES, "manifest").await?;
        let computed = OciDigest::sha256(&body);
        if let Some(expected) = &header_digest
            && expected != &computed
        {
            return Err(RegistryError::DigestMismatch {
                repository: repository.repository().to_owned(),
                reference: reference.to_owned(),
                expected: expected.to_string(),
                actual: computed.to_string(),
            });
        }
        if let Some(expected) = expected_digest
            && expected != &computed
        {
            return Err(RegistryError::DigestMismatch {
                repository: repository.repository().to_owned(),
                reference: reference.to_owned(),
                expected: expected.to_string(),
                actual: computed.to_string(),
            });
        }
        let body_media_type = parse_manifest_media_type(repository, &body)?;
        let size = u64::try_from(body.len()).map_err(|_| RegistryError::ResponseTooLarge {
            resource: format!("manifest for {}", repository.repository()),
            limit: MAX_MANIFEST_BYTES,
        })?;
        Ok(ResolvedManifest {
            digest: computed,
            media_type: body_media_type.or(header_media_type),
            size,
        })
    }

    /// Sends a `GET` request, solving at most one Bearer challenge.
    async fn get_with_auth(
        &self,
        repository: &RegistryRepository,
        url: &Url,
        accept: &str,
    ) -> Result<Response> {
        use secrecy::ExposeSecret as _;

        let default_scope = format!("repository:{}:pull", repository.repository());
        let mut token = self
            .tokens
            .cached(repository.registry(), &default_scope)
            .await;
        let mut retried = false;
        loop {
            let mut request = self.http.get(url.clone()).header(ACCEPT, accept);
            if let Some(token) = &token {
                request = request.bearer_auth(token.value.expose_secret());
            }
            let response = request.send().await?;
            if response.status() != StatusCode::UNAUTHORIZED || retried {
                return Ok(response);
            }
            let challenge = auth::bearer_challenge(response.headers(), repository.repository())?;
            let scope = challenge.scope.as_deref().unwrap_or(default_scope.as_str());
            let key = TokenKey::from_challenge(&challenge, scope);
            let fresh = self
                .token_for_challenge(repository, &challenge, scope, &key, token.as_ref())
                .await?;
            self.tokens
                .remember_route(repository.registry(), &default_scope, key)
                .await;
            token = Some(fresh);
            retried = true;
        }
    }

    /// Returns a token for `key`, refreshing at most once per concurrent stale
    /// token under the per-key lock.
    async fn token_for_challenge(
        &self,
        repository: &RegistryRepository,
        challenge: &BearerChallenge,
        scope: &str,
        key: &TokenKey,
        used_token: Option<&CachedToken>,
    ) -> Result<CachedToken> {
        let lock = self.tokens.key_lock(key).await;
        let _guard = lock.lock().await;
        if let Some(cached) = self.tokens.get(key).await
            && used_token.is_none_or(|used| used.generation != cached.generation)
        {
            return Ok(cached);
        }
        let fresh = self.fetch_token(repository, challenge, scope).await?;
        Ok(self.tokens.insert(key.clone(), fresh).await)
    }

    /// Requests a bearer token for `scope` from the challenge's realm.
    async fn fetch_token(
        &self,
        repository: &RegistryRepository,
        challenge: &BearerChallenge,
        scope: &str,
    ) -> Result<SecretString> {
        use secrecy::ExposeSecret as _;
        use zeroize::Zeroize as _;

        let url = auth::token_url(repository.repository(), challenge, scope)?;
        let mut request = self.http.get(url.clone()).header(ACCEPT, TAGS_ACCEPT);
        if let Some(credentials) = &self.credentials {
            request = request.basic_auth(
                credentials.username.expose_secret(),
                Some(credentials.password.expose_secret()),
            );
        }
        let response = request.send().await?;
        if !response.status().is_success() {
            return Err(status_error(
                response.status(),
                response.headers(),
                repository,
                &url,
            ));
        }
        let mut body = read_limited_body(response, MAX_TOKEN_BYTES, "token response").await?;
        let decoded: RawTokenResponse = match serde_json::from_slice(&body) {
            Ok(decoded) => decoded,
            Err(source) => {
                body.zeroize();
                return Err(RegistryError::Json {
                    repository: repository.repository().to_owned(),
                    source,
                });
            }
        };
        body.zeroize();
        decoded
            .token
            .filter(|token| !token.expose_secret().is_empty())
            .or_else(|| {
                decoded
                    .access_token
                    .filter(|token| !token.expose_secret().is_empty())
            })
            .ok_or_else(|| RegistryError::MissingToken {
                url: error::sanitize_url(url.as_str()),
            })
    }
}

impl Debug for RegistryClient {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        formatter
            .debug_struct("RegistryClient")
            .field("base_url", &self.base_override.as_ref().map(Url::as_str))
            .field(
                "credentials",
                &self.credentials.as_ref().map(|_| "<redacted>"),
            )
            .finish_non_exhaustive()
    }
}

/// Reads a response body, aborting once it exceeds `limit` bytes.
async fn read_limited_body(mut response: Response, limit: u64, resource: &str) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        let total =
            body.len()
                .checked_add(chunk.len())
                .ok_or_else(|| RegistryError::ResponseTooLarge {
                    resource: resource.to_owned(),
                    limit,
                })?;
        if total as u128 > u128::from(limit) {
            return Err(RegistryError::ResponseTooLarge {
                resource: resource.to_owned(),
                limit,
            });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Parses and validates the `Docker-Content-Digest` header, when present.
fn digest_header(
    response: &Response,
    repository: &RegistryRepository,
    reference: &str,
) -> Result<Option<OciDigest>> {
    let Some(value) = response.headers().get(DOCKER_CONTENT_DIGEST) else {
        return Ok(None);
    };
    let text = value
        .to_str()
        .map_err(|_| RegistryError::InvalidDigestHeader {
            repository: repository.repository().to_owned(),
            reference: reference.to_owned(),
            value: "<non-UTF-8>".to_owned(),
        })?;
    let value = text.trim();
    let digest: OciDigest = value
        .parse()
        .map_err(|_| RegistryError::InvalidDigestHeader {
            repository: repository.repository().to_owned(),
            reference: reference.to_owned(),
            value: error::sanitize_value(value),
        })?;
    Ok(Some(digest))
}

/// Extracts the media type essence from a `Content-Type` header.
#[must_use]
fn response_media_type(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(CONTENT_TYPE)?.to_str().ok()?;
    let essence = value.split(';').next()?.trim();
    (!essence.is_empty()).then(|| essence.to_owned())
}

/// Reads the optional `mediaType` field from a manifest JSON body.
fn parse_manifest_media_type(
    repository: &RegistryRepository,
    body: &[u8],
) -> Result<Option<String>> {
    let manifest: RawManifest =
        serde_json::from_slice(body).map_err(|source| RegistryError::Json {
            repository: repository.repository().to_owned(),
            source,
        })?;
    Ok(manifest
        .media_type
        .map(|media_type| media_type.trim().to_owned())
        .filter(|media_type| !media_type.is_empty()))
}

/// Rejects non-success statuses with a typed error.
fn check_status(response: &Response, repository: &RegistryRepository, url: &Url) -> Result<()> {
    if response.status().is_success() {
        return Ok(());
    }
    Err(status_error(
        response.status(),
        response.headers(),
        repository,
        url,
    ))
}

/// Maps a non-success HTTP status to a typed registry error.
fn status_error(
    status: StatusCode,
    headers: &HeaderMap,
    repository: &RegistryRepository,
    url: &Url,
) -> RegistryError {
    let code = status.as_u16();
    let sanitized = error::sanitize_url(url.as_str());
    let repository_name = repository.repository().to_owned();
    match code {
        404 => RegistryError::NotFound {
            repository: repository_name,
            url: sanitized,
        },
        429 => RegistryError::RateLimited {
            repository: repository_name,
            retry_after: http::retry_after(headers),
            url: sanitized,
        },
        401 | 403 => RegistryError::AccessDenied {
            status: code,
            registry: repository.registry().to_owned(),
            repository: repository_name,
        },
        _ => RegistryError::Http {
            status: code,
            repository: repository_name,
            url: sanitized,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::future::Future;

    use secrecy::SecretString;

    use super::{Credentials, RegistryClient};
    use crate::error::RegistryError;
    use crate::types::{OciDigest, RegistryRepository};

    #[test]
    fn debug_redacts_basic_credentials() -> Result<(), Box<dyn Error>> {
        let credentials = Credentials {
            username: SecretString::from("robot"),
            password: SecretString::from("s3cret"),
        };
        let debug = format!("{credentials:?}");
        assert!(!debug.contains("robot"), "{debug}");
        assert!(!debug.contains("s3cret"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");

        let client = RegistryClient::try_new()?.with_basic_auth("robot", "s3cret");
        let debug = format!("{client:?}");
        assert!(!debug.contains("robot"), "{debug}");
        assert!(!debug.contains("s3cret"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
        Ok(())
    }

    #[test]
    fn rejects_insecure_base_urls_in_client_construction() {
        for url in ["http://registry.example", "https://registry.example/v2"] {
            assert!(
                matches!(
                    RegistryClient::try_new_with_base_url(url),
                    Err(RegistryError::InvalidBaseUrl { .. })
                ),
                "base URL {url:?} must be rejected"
            );
        }
    }

    #[test]
    fn client_and_public_futures_are_send_and_sync() -> Result<(), Box<dyn Error>> {
        fn assert_send_sync<T: Send + Sync>() {}
        fn assert_send<F: Future + Send>(_: F) {}

        assert_send_sync::<RegistryClient>();
        let client = RegistryClient::try_new()?;
        let repository = RegistryRepository::parse("ghcr.io/owner/app")?;
        let digest = OciDigest::parse(&format!("sha256:{}", "a".repeat(64)))?;
        assert_send(client.list_tags(&repository, 1));
        assert_send(client.resolve_tag(&repository, "latest"));
        assert_send(client.resolve_digest(&repository, &digest));
        assert_send(client.resolve_reference(&repository, "latest"));
        Ok(())
    }
}
