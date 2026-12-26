//! Registry v2 manifest preflight checks.

mod challenge;

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use futures::StreamExt as _;
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, AUTHORIZATION, WWW_AUTHENTICATE};
use thiserror::Error;
use tokio::time::sleep;
use tracing::{debug, info, warn};
use url::Url;

use astrarium_kube::cluster::{RegistryAuth, RegistryCredentials};

use super::ImageOperations;
use super::reference::{self, Mirror, ResolvedImage};
use crate::run::RunError;

/// How long one manifest or token request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// How long one connection attempt may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum number of manifest checks in flight at once.
const PREFLIGHT_CONCURRENCY: usize = 16;

/// Manifest media types advertised for OCI indexes and image manifests.
const MANIFEST_ACCEPT: &str = "application/vnd.oci.image.index.v1+json, \
application/vnd.docker.distribution.manifest.list.v2+json, \
application/vnd.oci.image.manifest.v1+json, \
application/vnd.docker.distribution.manifest.v2+json";

/// A failure while checking one image manifest.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub(crate) enum MirrorError {
    /// The registry returned HTTP 404.
    #[error("manifest not found (HTTP 404)")]
    NotFound,
    /// Registry authentication failed or is not configured.
    #[error("authentication failed: {0}")]
    Auth(String),
    /// The registry returned an unexpected HTTP status.
    #[error("registry returned HTTP {status}")]
    Http {
        /// The HTTP status code.
        status: u16,
    },
    /// The registry token endpoint returned an unexpected HTTP status.
    #[error("token endpoint returned HTTP {status}")]
    TokenHttp {
        /// The HTTP status code.
        status: u16,
    },
    /// The HTTP request did not complete.
    #[error("registry request failed: {reason}")]
    Transport {
        /// A sanitized transport error.
        reason: String,
    },
    /// The registry or token endpoint returned an unexpected response.
    #[error("invalid registry response: {0}")]
    InvalidResponse(String),
    /// The local HTTP client or credentials could not be configured.
    #[error("{0}")]
    Config(String),
}

impl MirrorError {
    const fn retryable(&self) -> bool {
        match self {
            Self::Transport { .. } => true,
            Self::Http { status } | Self::TokenHttp { status } => {
                *status >= 500 || matches!(*status, 408 | 429)
            }
            Self::NotFound | Self::Auth(_) | Self::InvalidResponse(_) | Self::Config(_) => false,
        }
    }
}

fn status_error(status: StatusCode) -> MirrorError {
    match status {
        StatusCode::NOT_FOUND => MirrorError::NotFound,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            MirrorError::Auth(format!("registry returned HTTP {}", status.as_u16()))
        }
        other => MirrorError::Http {
            status: other.as_u16(),
        },
    }
}

fn transport_error(error: reqwest::Error) -> MirrorError {
    MirrorError::Transport {
        reason: error.without_url().to_string(),
    }
}

/// Retry settings for manifest preflight requests.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MirrorRetryPolicy {
    /// Maximum number of attempts; values below one are treated as one.
    pub(crate) attempts: u32,
    /// Delay before the first retry; doubles on each subsequent retry.
    pub(crate) initial_delay: Duration,
}

impl Default for MirrorRetryPolicy {
    fn default() -> Self {
        Self::new(3, Duration::from_secs(1))
    }
}

impl MirrorRetryPolicy {
    /// Creates a retry policy.
    #[must_use]
    pub(crate) const fn new(attempts: u32, initial_delay: Duration) -> Self {
        Self {
            attempts,
            initial_delay,
        }
    }

    fn delay_after(&self, attempt: u32) -> Duration {
        let shift = attempt.saturating_sub(1).min(31);
        self.initial_delay.saturating_mul(1_u32 << shift)
    }
}

fn redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        match redirect_decision(attempt.previous(), attempt.url()) {
            Ok(()) => attempt.follow(),
            Err(message) => attempt.error(message),
        }
    })
}

fn redirect_decision(previous: &[Url], next: &Url) -> Result<(), &'static str> {
    if let Some(current) = previous.last()
        && current.scheme().eq_ignore_ascii_case("https")
        && next.scheme().eq_ignore_ascii_case("http")
    {
        return Err("refusing to follow an HTTPS-to-HTTP redirect");
    }
    if previous.len() > 5 {
        return Err("too many redirects");
    }
    Ok(())
}

/// HTTP client for registry v2 manifest existence checks.
pub(crate) struct HttpManifestClient {
    http: reqwest::Client,
    credentials: RegistryCredentials,
    retry: MirrorRetryPolicy,
}

impl fmt::Debug for HttpManifestClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HttpManifestClient")
            .field("credentials", &self.credentials)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

impl HttpManifestClient {
    /// Creates a manifest client with an explicit request timeout.
    ///
    /// # Errors
    ///
    /// Returns [`MirrorError::Config`] when the reqwest client cannot be built.
    pub(crate) fn new(
        credentials: RegistryCredentials,
        retry: MirrorRetryPolicy,
    ) -> Result<Self, MirrorError> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("astrarium/", env!("CARGO_PKG_VERSION")))
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(redirect_policy())
            .build()
            .map_err(|error| {
                MirrorError::Config(format!(
                    "could not create registry HTTP client: {}",
                    error.without_url()
                ))
            })?;
        Ok(Self {
            http,
            credentials,
            retry,
        })
    }

    /// Checks that the image's manifest exists in its mirror.
    ///
    /// `HEAD` is tried first and falls back to `GET` on 405/501. A 401
    /// response triggers one authentication retry using the Bearer token
    /// protocol or HTTP Basic when the challenge asks for it. 5xx, 408, 429
    /// and transport failures are retried with exponential backoff; 404 and
    /// authentication failures return immediately.
    ///
    /// # Errors
    ///
    /// Returns [`MirrorError`] describing why the manifest is unavailable.
    pub(crate) async fn check_manifest(&self, target: &ResolvedImage) -> Result<(), MirrorError> {
        let attempts = self.retry.attempts.max(1);
        let mut attempt = 1;
        loop {
            match self.attempt(target).await {
                Ok(()) => return Ok(()),
                Err(error) if error.retryable() && attempt < attempts => {
                    let delay = self.retry.delay_after(attempt);
                    if !delay.is_zero() {
                        sleep(delay).await;
                    }
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn attempt(&self, target: &ResolvedImage) -> Result<(), MirrorError> {
        let response = self.request_with_auth(target).await?;
        let status = response.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(status_error(status))
        }
    }

    async fn request_with_auth(
        &self,
        target: &ResolvedImage,
    ) -> Result<reqwest::Response, MirrorError> {
        let mut method = reqwest::Method::HEAD;
        let mut authorization: Option<String> = None;
        for _ in 0..4 {
            let response = self
                .send(target, method.clone(), authorization.as_deref())
                .await?;
            let status = response.status();
            if status == StatusCode::UNAUTHORIZED && authorization.is_none() {
                authorization = Some(self.authorize(target, &response).await?);
                continue;
            }
            if matches!(
                status,
                StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
            ) && method == reqwest::Method::HEAD
            {
                method = reqwest::Method::GET;
                continue;
            }
            return Ok(response);
        }
        Err(MirrorError::InvalidResponse(
            "too many authentication or method retries".to_owned(),
        ))
    }

    async fn send(
        &self,
        target: &ResolvedImage,
        method: reqwest::Method,
        authorization: Option<&str>,
    ) -> Result<reqwest::Response, MirrorError> {
        let mut request = self
            .http
            .request(method, target.manifest_url.clone())
            .header(ACCEPT, MANIFEST_ACCEPT);
        if let Some(authorization) = authorization {
            request = request.header(AUTHORIZATION, authorization);
        }
        request.send().await.map_err(transport_error)
    }

    async fn authorize(
        &self,
        target: &ResolvedImage,
        response: &reqwest::Response,
    ) -> Result<String, MirrorError> {
        let mut values = Vec::new();
        for header in response.headers().get_all(WWW_AUTHENTICATE) {
            let value = header.to_str().map_err(|_| {
                MirrorError::Auth(
                    "registry returned a non-UTF-8 WWW-Authenticate challenge".to_owned(),
                )
            })?;
            values.push(value);
        }
        if values.is_empty() {
            return Err(MirrorError::Auth(
                "registry returned HTTP 401 without a WWW-Authenticate challenge".to_owned(),
            ));
        }
        let challenges = challenge::parse_all(values).map_err(MirrorError::Auth)?;
        if let Some(challenge) = challenges.iter().find_map(|challenge| match challenge {
            challenge::Challenge::Bearer(challenge) => Some(challenge),
            challenge::Challenge::Basic | challenge::Challenge::Other(_) => None,
        }) {
            let token = self.bearer_token(target, challenge).await?;
            return Ok(format!("Bearer {token}"));
        }
        if challenges
            .iter()
            .any(|challenge| matches!(challenge, challenge::Challenge::Basic))
        {
            let credential = self.credentials_for(target).ok_or_else(|| {
                MirrorError::Auth(format!(
                    "registry {} requires Basic authentication but no credentials are configured",
                    target
                        .endpoint
                        .host_str()
                        .map_or_else(|| "mirror".to_owned(), str::to_owned)
                ))
            })?;
            return Ok(credential.basic_authorization());
        }
        Err(MirrorError::Auth(
            "registry offered no supported authentication scheme".to_owned(),
        ))
    }

    fn credentials_for(&self, target: &ResolvedImage) -> Option<&RegistryAuth> {
        self.credentials
            .for_url(&target.endpoint)
            .or_else(|| self.credentials.for_host(&target.upstream))
    }

    async fn bearer_token(
        &self,
        target: &ResolvedImage,
        challenge: &challenge::BearerChallenge,
    ) -> Result<String, MirrorError> {
        let mut realm = Url::parse(&challenge.realm).map_err(|error| {
            MirrorError::Auth(format!("token realm is not a valid URL: {error}"))
        })?;
        if !matches!(realm.scheme(), "http" | "https") || realm.host_str().is_none() {
            return Err(MirrorError::Auth(
                "token realm must be an http(s) URL with a host".to_owned(),
            ));
        }
        if !realm.username().is_empty() || realm.password().is_some() {
            return Err(MirrorError::Auth(
                "token realm must not contain user information".to_owned(),
            ));
        }
        if target.endpoint.scheme().eq_ignore_ascii_case("https")
            && realm.scheme().eq_ignore_ascii_case("http")
        {
            return Err(MirrorError::Auth(
                "refusing to downgrade token authentication from HTTPS mirror endpoint to HTTP realm"
                    .to_owned(),
            ));
        }
        {
            let mut query = realm.query_pairs_mut();
            if let Some(service) = &challenge.service {
                query.append_pair("service", service);
            }
            if let Some(scope) = &challenge.scope {
                query.append_pair("scope", scope);
            }
        }
        let mut request = self.http.get(realm).header(ACCEPT, "application/json");
        if let Some(credential) = self.credentials_for(target) {
            request = request.header(AUTHORIZATION, credential.basic_authorization());
        }
        let response = request.send().await.map_err(transport_error)?;
        let status = response.status();
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Err(MirrorError::Auth(format!(
                "token endpoint returned HTTP {}",
                status.as_u16()
            )));
        }
        if !status.is_success() {
            return Err(MirrorError::TokenHttp {
                status: status.as_u16(),
            });
        }
        let document: serde_json::Value = response.json().await.map_err(|error| {
            MirrorError::InvalidResponse(format!(
                "token endpoint did not return valid JSON: {}",
                error.without_url()
            ))
        })?;
        ["token", "access_token"]
            .iter()
            .find_map(|key| {
                document
                    .get(*key)
                    .and_then(serde_json::Value::as_str)
                    .filter(|token| !token.is_empty())
            })
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                MirrorError::InvalidResponse(
                    "token response has no token or access_token".to_owned(),
                )
            })
    }
}

/// Checks every image in `images` against its configured mirror.
///
/// Images whose upstream registry has no configured mirror are skipped and
/// counted in the summary log. All failures are collected and returned as one
/// [`RunError::ImagePreflight`].
///
/// # Errors
///
/// Returns [`RunError::ImagePreflight`] when one or more images are malformed
/// or their manifests are missing or unreachable.
pub(crate) async fn check_images(
    images: &BTreeSet<String>,
    mirrors: &[Mirror],
    operations: &dyn ImageOperations,
) -> Result<(), RunError> {
    let mut checked = 0_usize;
    let mut skipped = 0_usize;
    let mut skipped_images = Vec::new();
    let mut failures = Vec::new();
    let mut targets = Vec::new();
    for image in images {
        match reference::resolve_image(image, mirrors) {
            Ok(Some(target)) => targets.push((image.clone(), target)),
            Ok(None) => {
                skipped += 1;
                skipped_images.push(Failure {
                    image: image.clone(),
                    mirror_url: None,
                    reason: "no registry mirror is configured for the image upstream".to_owned(),
                });
                warn!(
                    image = %image,
                    "no registry mirror is configured for the image upstream; skipping preflight check"
                );
            }
            Err(reason) => failures.push(Failure {
                image: image.clone(),
                mirror_url: None,
                reason,
            }),
        }
    }
    let results = futures::stream::iter(targets)
        .map(|(image, target)| async move {
            let result = operations.check_manifest(&target).await;
            (image, target.manifest_url, result)
        })
        .buffer_unordered(PREFLIGHT_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    for (image, manifest_url, result) in results {
        match result {
            Ok(()) => {
                checked += 1;
                debug!(
                    image = %image,
                    url = %manifest_url,
                    "image manifest verified"
                );
            }
            Err(error) => failures.push(Failure {
                image,
                mirror_url: Some(manifest_url),
                reason: error.to_string(),
            }),
        }
    }
    if failures.is_empty() && checked == 0 && skipped > 0 {
        skipped_images.sort_by(|left, right| left.image.cmp(&right.image));
        let lines = skipped_images
            .iter()
            .map(Failure::format_line)
            .collect::<Vec<_>>()
            .join("\n");
        warn!(
            skipped,
            "image preflight refused to succeed because no image has a configured registry mirror"
        );
        return Err(RunError::ImagePreflight {
            count: skipped,
            failures: lines,
        });
    }
    if failures.is_empty() {
        info!(
            checked,
            skipped, "container images are available through the registry mirror"
        );
        return Ok(());
    }
    failures.sort_by(|left, right| left.image.cmp(&right.image));
    let lines = failures
        .iter()
        .map(Failure::format_line)
        .collect::<Vec<_>>()
        .join("\n");
    warn!(
        failures = failures.len(),
        checked, skipped, "image preflight failed"
    );
    Err(RunError::ImagePreflight {
        count: failures.len(),
        failures: lines,
    })
}

struct Failure {
    image: String,
    mirror_url: Option<Url>,
    reason: String,
}

impl Failure {
    fn format_line(&self) -> String {
        self.mirror_url.as_ref().map_or_else(
            || format!("  - {}: {}", self.image, self.reason),
            |url| format!("  - {} ({url}): {}", self.image, self.reason),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::extract::State as AxumState;
    use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
    use axum::response::IntoResponse;
    use axum::routing::any;
    use serde_json::json;

    use astrarium_suite::manifest::RegistryMirror;

    use super::*;

    #[tokio::test]
    async fn enabled_registry_with_empty_mirrors_does_not_claim_success() {
        #[derive(Debug, Default)]
        struct NoCalls;
        #[async_trait::async_trait]
        impl ImageOperations for NoCalls {
            async fn check_manifest(&self, _target: &ResolvedImage) -> Result<(), MirrorError> {
                panic!("no mirror must not issue a manifest request");
            }
            async fn prepull(
                &self,
                _target: &ResolvedImage,
            ) -> Result<(), astrarium_kube::cluster::ClusterError> {
                Ok(())
            }
        }
        let images = BTreeSet::from(["busybox:1".to_owned()]);
        let error = check_images(&images, &[], &NoCalls)
            .await
            .expect_err("misconfigured mirrors must fail");
        assert!(matches!(error, RunError::ImagePreflight { count: 1, .. }));
    }

    #[test]
    fn redirect_policy_rejects_https_downgrade_and_allows_same_scheme_or_upgrade() {
        let http = |value: &str| Url::parse(value).expect("url");
        assert!(
            redirect_decision(
                &[http("https://registry.example.com/v2/demo")],
                &http("http://registry.example.com/v2/demo")
            )
            .is_err()
        );
        assert!(
            redirect_decision(
                &[http("http://registry.example.com/v2/demo")],
                &http("https://registry.example.com/v2/demo")
            )
            .is_ok()
        );
        assert!(
            redirect_decision(
                &[http("https://registry.example.com/v2/demo")],
                &http("https://other.example.com/v2/demo")
            )
            .is_ok()
        );
        let chain: Vec<Url> = (0..=6)
            .map(|index| http(&format!("https://registry.example.com/{index}")))
            .collect();
        assert!(redirect_decision(&chain, &http("https://registry.example.com/next")).is_err());
    }

    #[tokio::test]
    async fn follows_same_scheme_redirects() {
        #[derive(Default)]
        struct State {
            redirected: AtomicUsize,
            base: Mutex<String>,
        }
        async fn redirect(AxumState(state): AxumState<Arc<State>>) -> axum::response::Response {
            let location = format!("{}/redirected", state.base.lock().expect("state"));
            (
                StatusCode::TEMPORARY_REDIRECT,
                [(reqwest::header::LOCATION, location)],
            )
                .into_response()
        }
        async fn redirected(AxumState(state): AxumState<Arc<State>>) -> StatusCode {
            state.redirected.fetch_add(1, Ordering::SeqCst);
            StatusCode::OK
        }
        let state = Arc::new(State::default());
        let router = Router::new()
            .route("/v2/docker.io/library/demo/manifests/1", any(redirect))
            .route("/redirected", any(redirected))
            .with_state(Arc::clone(&state));
        let (base, server) = serve(router).await;
        *state.base.lock().expect("state") = base.clone();
        let client = HttpManifestClient::new(
            RegistryCredentials::default(),
            MirrorRetryPolicy::new(1, Duration::ZERO),
        )
        .expect("client");
        client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect("same-scheme redirect followed");
        assert_eq!(state.redirected.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[test]
    fn retry_policy_backs_off_exponentially() {
        let policy = MirrorRetryPolicy::new(3, Duration::from_secs(1));
        assert_eq!(policy.delay_after(1), Duration::from_secs(1));
        assert_eq!(policy.delay_after(2), Duration::from_secs(2));
        assert_eq!(policy.attempts, 3);
    }

    fn resolved_for(url: &str) -> ResolvedImage {
        ResolvedImage {
            image: "demo:1".to_owned(),
            upstream: "docker.io".to_owned(),
            endpoint: Url::parse(url).expect("endpoint"),
            manifest_url: Url::parse(&format!("{url}/library/demo/manifests/1")).expect("url"),
            mirror_reference: Ok("registry.example/docker.io/library/demo:1".to_owned()),
        }
    }

    async fn serve(router: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        let handle = tokio::spawn(async move {
            axum::serve(listener, router).await.expect("server");
        });
        (format!("http://{address}"), handle)
    }

    #[tokio::test]
    async fn bearer_challenge_requests_token_with_basic_credentials() {
        #[derive(Default)]
        struct State {
            manifest_requests: Mutex<usize>,
            token_requests: Mutex<usize>,
            query: Mutex<Option<String>>,
            token_auth: Mutex<Option<String>>,
            manifest_auth: Mutex<Vec<Option<String>>>,
            accept: Mutex<Option<String>>,
            base: Mutex<String>,
        }

        async fn token(
            AxumState(state): AxumState<Arc<State>>,
            uri: Uri,
            headers: HeaderMap,
        ) -> impl IntoResponse {
            *state.token_requests.lock().expect("state") += 1;
            *state.query.lock().expect("state") = Some(uri.query().unwrap_or_default().to_owned());
            *state.token_auth.lock().expect("state") = headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            (
                StatusCode::OK,
                axum::Json(json!({"token": "", "access_token": "secret-token"})),
            )
                .into_response()
        }

        async fn manifest(
            AxumState(state): AxumState<Arc<State>>,
            headers: HeaderMap,
        ) -> axum::response::Response {
            *state.manifest_requests.lock().expect("state") += 1;
            let auth = headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            if auth.as_deref() == Some("Bearer secret-token") {
                return StatusCode::OK.into_response();
            }
            *state.accept.lock().expect("state") = headers
                .get("accept")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            state.manifest_auth.lock().expect("state").push(auth);
            let base = state.base.lock().expect("state").clone();
            let mut challenge = HeaderMap::new();
            challenge.append(
                WWW_AUTHENTICATE,
                HeaderValue::from_static("Basic realm=\"registry\""),
            );
            challenge.append(
                WWW_AUTHENTICATE,
                HeaderValue::from_str(&format!(
                    "Bearer realm = \"{base}/token\", service=\"registry.example\", scope=\"repository:library/demo:pull\", scope=\"repository:library/other:pull\""
                ))
                .expect("header"),
            );
            (StatusCode::UNAUTHORIZED, challenge).into_response()
        }

        let state = Arc::new(State::default());
        let router = Router::new()
            .route("/token", axum::routing::get(token))
            .route("/v2/docker.io/library/demo/manifests/1", any(manifest))
            .with_state(Arc::clone(&state));
        let (base, server) = serve(router).await;
        *state.base.lock().expect("state") = base.clone();

        let client = HttpManifestClient::new(
            RegistryCredentials::from_user_password("user", "secret"),
            MirrorRetryPolicy::new(3, Duration::ZERO),
        )
        .expect("client");
        let target = resolved_for(&format!("{base}/v2/docker.io"));
        client.check_manifest(&target).await.expect("manifest ok");

        assert_eq!(*state.manifest_requests.lock().expect("state"), 2);
        assert_eq!(*state.token_requests.lock().expect("state"), 1);
        let query = state.query.lock().expect("state").clone().expect("query");
        assert!(query.contains("service=registry.example"), "{query}");
        assert!(
            query.contains("repository%3Alibrary%2Fdemo%3Apull"),
            "{query}"
        );
        assert!(
            query.contains("repository%3Alibrary%2Fother%3Apull"),
            "{query}"
        );
        assert_eq!(
            state.token_auth.lock().expect("state").as_deref(),
            Some("Basic dXNlcjpzZWNyZXQ=")
        );
        assert_eq!(*state.manifest_auth.lock().expect("state"), vec![None]);
        let accept = state.accept.lock().expect("state").clone().expect("accept");
        for media_type in [
            "application/vnd.oci.image.index.v1+json",
            "application/vnd.docker.distribution.manifest.list.v2+json",
            "application/vnd.oci.image.manifest.v1+json",
            "application/vnd.docker.distribution.manifest.v2+json",
        ] {
            assert!(accept.contains(media_type), "{accept}");
        }
        server.abort();
    }

    #[tokio::test]
    async fn retries_5xx_three_times_and_stops_immediately_on_404() {
        #[derive(Default)]
        struct State {
            requests: Mutex<usize>,
        }

        async fn flaky(AxumState(state): AxumState<Arc<State>>) -> StatusCode {
            let mut count = state.requests.lock().expect("state");
            *count += 1;
            if *count < 3 {
                StatusCode::INTERNAL_SERVER_ERROR
            } else {
                StatusCode::OK
            }
        }

        let state = Arc::new(State::default());
        let router = Router::new()
            .route("/v2/docker.io/library/demo/manifests/1", any(flaky))
            .with_state(Arc::clone(&state));
        let (base, server) = serve(router).await;
        let client = HttpManifestClient::new(
            RegistryCredentials::default(),
            MirrorRetryPolicy::new(3, Duration::ZERO),
        )
        .expect("client");
        client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect("third attempt succeeds");
        assert_eq!(*state.requests.lock().expect("state"), 3);
        server.abort();

        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        let router = Router::new().route(
            "/v2/docker.io/library/demo/manifests/1",
            any(move || {
                let counter = Arc::clone(&counter);
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NOT_FOUND
                }
            }),
        );
        let (base, server) = serve(router).await;
        let error = client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect_err("missing manifest");
        assert_eq!(error, MirrorError::NotFound);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn failing_5xx_uses_all_attempts_and_reports_http_status() {
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        let router = Router::new().route(
            "/v2/docker.io/library/demo/manifests/1",
            any(move || {
                let counter = Arc::clone(&counter);
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    StatusCode::BAD_GATEWAY
                }
            }),
        );
        let (base, server) = serve(router).await;
        let client = HttpManifestClient::new(
            RegistryCredentials::default(),
            MirrorRetryPolicy::new(3, Duration::ZERO),
        )
        .expect("client");
        let error = client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect_err("bad gateway");
        assert_eq!(error, MirrorError::Http { status: 502 });
        assert_eq!(requests.load(Ordering::SeqCst), 3);
        server.abort();
    }

    #[tokio::test]
    async fn head_falls_back_to_get_on_method_not_allowed() {
        #[derive(Default)]
        struct State {
            methods: Mutex<Vec<String>>,
        }
        async fn handler(AxumState(state): AxumState<Arc<State>>, method: Method) -> StatusCode {
            state
                .methods
                .lock()
                .expect("state")
                .push(method.as_str().to_owned());
            if method == Method::HEAD {
                StatusCode::METHOD_NOT_ALLOWED
            } else {
                StatusCode::OK
            }
        }
        let state = Arc::new(State::default());
        let router = Router::new()
            .route("/v2/docker.io/library/demo/manifests/1", any(handler))
            .with_state(Arc::clone(&state));
        let (base, server) = serve(router).await;
        let client = HttpManifestClient::new(
            RegistryCredentials::default(),
            MirrorRetryPolicy::new(1, Duration::ZERO),
        )
        .expect("client");
        client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect("get fallback");
        assert_eq!(
            *state.methods.lock().expect("state"),
            vec!["HEAD".to_owned(), "GET".to_owned()]
        );
        server.abort();
    }

    #[tokio::test]
    async fn authentication_errors_do_not_leak_credentials_or_tokens() {
        let router = Router::new().route(
            "/v2/docker.io/library/demo/manifests/1",
            any(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    [(
                        WWW_AUTHENTICATE,
                        "Bearer realm=\"http://127.0.0.1:1/token\",service=\"registry\"",
                    )],
                )
            }),
        );
        let (base, server) = serve(router).await;
        let client = HttpManifestClient::new(
            RegistryCredentials::from_user_password("user", "topsecret"),
            MirrorRetryPolicy::new(1, Duration::ZERO),
        )
        .expect("client");
        let error = client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect_err("token endpoint unreachable");
        let message = error.to_string();
        assert!(!message.contains("topsecret"), "{message}");
        assert!(!message.contains("user:"), "{message}");
        server.abort();
    }

    #[tokio::test]
    async fn rejects_insecure_or_userinfo_token_realms() {
        #[derive(Default)]
        struct State {
            realm: Mutex<String>,
            token_requests: Mutex<usize>,
        }
        async fn token(AxumState(state): AxumState<Arc<State>>) -> impl IntoResponse {
            *state.token_requests.lock().expect("state") += 1;
            (StatusCode::OK, axum::Json(json!({"token": "secret-token"})))
        }
        async fn manifest(AxumState(state): AxumState<Arc<State>>) -> axum::response::Response {
            let realm = state.realm.lock().expect("state").clone();
            (
                StatusCode::UNAUTHORIZED,
                [(
                    WWW_AUTHENTICATE,
                    format!("Bearer realm=\"{realm}\",service=\"registry\""),
                )],
            )
                .into_response()
        }
        let state = Arc::new(State::default());
        let router = Router::new()
            .route("/token", axum::routing::get(token))
            .route("/v2/docker.io/library/demo/manifests/1", any(manifest))
            .with_state(Arc::clone(&state));
        let (base, server) = serve(router).await;
        let client = HttpManifestClient::new(
            RegistryCredentials::from_user_password("user", "topsecret"),
            MirrorRetryPolicy::new(3, Duration::ZERO),
        )
        .expect("client");

        *state.realm.lock().expect("state") = format!("{base}/token");
        let mut target = resolved_for(&format!("{base}/v2/docker.io"));
        target.endpoint = Url::parse("https://registry.example.com/v2/docker.io").expect("url");
        let error = client
            .check_manifest(&target)
            .await
            .expect_err("https endpoint refuses http realm");
        assert!(error.to_string().contains("downgrade"), "{error}");
        assert_eq!(*state.token_requests.lock().expect("state"), 0);

        *state.realm.lock().expect("state") = format!(
            "http://user:secret@{}/token",
            base.trim_start_matches("http://")
        );
        let error = client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect_err("userinfo realm rejected");
        assert!(error.to_string().contains("user information"), "{error}");
        assert!(!error.to_string().contains("secret"));
        assert_eq!(*state.token_requests.lock().expect("state"), 0);
        server.abort();
    }

    #[tokio::test]
    async fn auth_errors_are_immediate_and_clear() {
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        let router = Router::new().route(
            "/v2/docker.io/library/demo/manifests/1",
            any(move || {
                let counter = Arc::clone(&counter);
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    StatusCode::FORBIDDEN
                }
            }),
        );
        let (base, server) = serve(router).await;
        let client = HttpManifestClient::new(
            RegistryCredentials::from_user_password("user", "topsecret"),
            MirrorRetryPolicy::new(3, Duration::ZERO),
        )
        .expect("client");
        let error = client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect_err("forbidden");
        assert!(matches!(error, MirrorError::Auth(_)));
        assert!(error.to_string().contains("HTTP 403"), "{error}");
        assert!(!error.to_string().contains("topsecret"));
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        server.abort();

        let router = Router::new().route(
            "/v2/docker.io/library/demo/manifests/1",
            any(|| async { StatusCode::UNAUTHORIZED }),
        );
        let (base, server) = serve(router).await;
        let error = client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect_err("missing challenge");
        assert!(
            error
                .to_string()
                .contains("without a WWW-Authenticate challenge"),
            "{error}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn basic_challenge_retries_with_credentials() {
        #[derive(Default)]
        struct State {
            requests: Mutex<usize>,
            auth: Mutex<Vec<Option<String>>>,
        }
        async fn handler(
            AxumState(state): AxumState<Arc<State>>,
            headers: HeaderMap,
        ) -> axum::response::Response {
            *state.requests.lock().expect("state") += 1;
            let auth = headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            state.auth.lock().expect("state").push(auth.clone());
            if auth.as_deref() == Some("Basic dXNlcjpzZWNyZXQ=") {
                StatusCode::OK.into_response()
            } else {
                (
                    StatusCode::UNAUTHORIZED,
                    [(WWW_AUTHENTICATE, "Basic realm=\"registry\"")],
                )
                    .into_response()
            }
        }
        let state = Arc::new(State::default());
        let router = Router::new()
            .route("/v2/docker.io/library/demo/manifests/1", any(handler))
            .with_state(Arc::clone(&state));
        let (base, server) = serve(router).await;
        let client = HttpManifestClient::new(
            RegistryCredentials::from_user_password("user", "secret"),
            MirrorRetryPolicy::new(1, Duration::ZERO),
        )
        .expect("client");
        client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect("basic auth succeeds");
        assert_eq!(
            *state.auth.lock().expect("state"),
            vec![None, Some("Basic dXNlcjpzZWNyZXQ=".to_owned())]
        );
        assert_eq!(*state.requests.lock().expect("state"), 2);
        server.abort();
    }

    #[tokio::test]
    async fn check_images_rejects_all_unmirrored_images() {
        #[derive(Debug, Default)]
        struct NoCalls;
        #[async_trait::async_trait]
        impl ImageOperations for NoCalls {
            async fn check_manifest(&self, _target: &ResolvedImage) -> Result<(), MirrorError> {
                panic!("unmirrored image must not be checked");
            }
            async fn prepull(
                &self,
                _target: &ResolvedImage,
            ) -> Result<(), astrarium_kube::cluster::ClusterError> {
                panic!("unmirrored image must not be pre-pulled");
            }
        }
        let mirror_config = [RegistryMirror {
            upstream: "docker.io".to_owned(),
            endpoint: "https://registry.example.com/v2/docker.io".to_owned(),
            override_path: true,
            fallback: false,
        }];
        let mirrors = reference::expand_mirrors(&mirror_config, None).expect("mirrors");
        let images = BTreeSet::from(["quay.io/team/app:1".to_owned()]);
        let error = check_images(&images, &mirrors, &NoCalls)
            .await
            .expect_err("all unmirrored images are rejected");
        let RunError::ImagePreflight { count, failures } = error else {
            panic!("unexpected error: {error:?}");
        };
        assert_eq!(count, 1);
        assert!(failures.contains("quay.io/team/app:1"), "{failures}");
        assert!(failures.contains("no registry mirror"), "{failures}");
    }

    #[tokio::test]
    async fn check_images_skips_unmirrored_images_when_others_are_checked() {
        #[derive(Debug, Default)]
        struct CountingOperations {
            checked: Mutex<Vec<String>>,
        }
        #[async_trait::async_trait]
        impl ImageOperations for CountingOperations {
            async fn check_manifest(&self, target: &ResolvedImage) -> Result<(), MirrorError> {
                self.checked
                    .lock()
                    .expect("state")
                    .push(target.image.clone());
                Ok(())
            }
            async fn prepull(
                &self,
                _target: &ResolvedImage,
            ) -> Result<(), astrarium_kube::cluster::ClusterError> {
                Ok(())
            }
        }
        let mirror_config = [RegistryMirror {
            upstream: "docker.io".to_owned(),
            endpoint: "https://registry.example.com/v2/docker.io".to_owned(),
            override_path: true,
            fallback: false,
        }];
        let mirrors = reference::expand_mirrors(&mirror_config, None).expect("mirrors");
        let images = BTreeSet::from(["busybox:1".to_owned(), "quay.io/team/app:1".to_owned()]);
        let operations = CountingOperations::default();
        check_images(&images, &mirrors, &operations)
            .await
            .expect("mirrored image checked, unmirrored skipped");
        assert_eq!(
            *operations.checked.lock().expect("state"),
            vec!["busybox:1".to_owned()]
        );
    }

    #[tokio::test]
    async fn check_images_aggregates_failures_and_skips_unmirrored_hosts() {
        #[derive(Debug)]
        struct FakeOperations {
            checked: Mutex<Vec<String>>,
            failed: BTreeSet<String>,
        }
        #[async_trait::async_trait]
        impl ImageOperations for FakeOperations {
            async fn check_manifest(&self, target: &ResolvedImage) -> Result<(), MirrorError> {
                self.checked
                    .lock()
                    .expect("state")
                    .push(target.image.clone());
                if self.failed.contains(&target.image) {
                    Err(MirrorError::NotFound)
                } else {
                    Ok(())
                }
            }

            async fn prepull(
                &self,
                _target: &ResolvedImage,
            ) -> Result<(), astrarium_kube::cluster::ClusterError> {
                Ok(())
            }
        }

        let mirror_config = [RegistryMirror {
            upstream: "docker.io".to_owned(),
            endpoint: "https://registry.example.com/v2/docker.io".to_owned(),
            override_path: true,
            fallback: false,
        }];
        let mirrors = reference::expand_mirrors(&mirror_config, None).expect("mirrors");
        let images = BTreeSet::from([
            "busybox:1".to_owned(),
            "missing:2".to_owned(),
            "quay.io/team/app:3".to_owned(),
        ]);
        let operations = FakeOperations {
            checked: Mutex::new(Vec::new()),
            failed: BTreeSet::from(["missing:2".to_owned()]),
        };
        let error = check_images(&images, &mirrors, &operations)
            .await
            .expect_err("preflight failed");
        let RunError::ImagePreflight { count, failures } = error else {
            panic!("unexpected error: {error:?}");
        };
        assert_eq!(count, 1);
        assert!(failures.contains("missing:2"), "{failures}");
        assert!(
            failures
                .contains("https://registry.example.com/v2/docker.io/library/missing/manifests/2"),
            "{failures}"
        );
        assert!(failures.contains("manifest not found"), "{failures}");
        assert_eq!(
            operations.checked.lock().expect("state").as_slice(),
            ["busybox:1", "missing:2"]
        );
    }

    #[tokio::test]
    async fn check_images_runs_concurrently_with_a_bounded_window() {
        #[derive(Debug)]
        struct ConcurrentOperations {
            barrier: Arc<tokio::sync::Barrier>,
            in_flight: AtomicUsize,
            peak: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl ImageOperations for ConcurrentOperations {
            async fn check_manifest(&self, _target: &ResolvedImage) -> Result<(), MirrorError> {
                let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                self.peak.fetch_max(current, Ordering::SeqCst);
                self.barrier.wait().await;
                tokio::task::yield_now().await;
                self.in_flight.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            }

            async fn prepull(
                &self,
                _target: &ResolvedImage,
            ) -> Result<(), astrarium_kube::cluster::ClusterError> {
                Ok(())
            }
        }

        let mirror_config = [RegistryMirror {
            upstream: "docker.io".to_owned(),
            endpoint: "https://registry.example.com/v2/docker.io".to_owned(),
            override_path: true,
            fallback: false,
        }];
        let mirrors = reference::expand_mirrors(&mirror_config, None).expect("mirrors");
        let images = (0..32)
            .map(|index| format!("docker.io/library/demo{index}:1"))
            .collect::<BTreeSet<_>>();
        let operations = ConcurrentOperations {
            barrier: Arc::new(tokio::sync::Barrier::new(4)),
            in_flight: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        };
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            check_images(&images, &mirrors, &operations),
        )
        .await
        .expect("concurrent checks did not wait for a serial barrier");
        result.expect("checks succeeded");
        let peak = operations.peak.load(Ordering::SeqCst);
        assert!(peak >= 4, "checks did not overlap: peak {peak}");
        assert!(
            peak <= PREFLIGHT_CONCURRENCY,
            "checks exceeded the concurrency bound: peak {peak}"
        );
    }

    #[tokio::test]
    async fn token_endpoint_404_is_reported_as_a_token_error() {
        #[derive(Default)]
        struct State {
            base: Mutex<String>,
            manifest_requests: AtomicUsize,
            token_requests: AtomicUsize,
        }

        async fn manifest(AxumState(state): AxumState<Arc<State>>) -> axum::response::Response {
            state.manifest_requests.fetch_add(1, Ordering::SeqCst);
            let base = state.base.lock().expect("state").clone();
            (
                StatusCode::UNAUTHORIZED,
                [(
                    WWW_AUTHENTICATE,
                    format!("Bearer realm=\"{base}/token\",service=\"registry.example\""),
                )],
            )
                .into_response()
        }

        async fn token(AxumState(state): AxumState<Arc<State>>) -> StatusCode {
            state.token_requests.fetch_add(1, Ordering::SeqCst);
            StatusCode::NOT_FOUND
        }

        let state = Arc::new(State::default());
        let router = Router::new()
            .route("/token", axum::routing::get(token))
            .route("/v2/docker.io/library/demo/manifests/1", any(manifest))
            .with_state(Arc::clone(&state));
        let (base, server) = serve(router).await;
        *state.base.lock().expect("state") = base.clone();
        let client = HttpManifestClient::new(
            RegistryCredentials::default(),
            MirrorRetryPolicy::new(3, Duration::ZERO),
        )
        .expect("client");
        let error = client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect_err("token endpoint missing");
        assert_eq!(error, MirrorError::TokenHttp { status: 404 });
        let message = error.to_string();
        assert!(
            message.contains("token endpoint returned HTTP 404"),
            "{message}"
        );
        assert!(!message.contains("manifest not found"), "{message}");
        assert_eq!(state.manifest_requests.load(Ordering::SeqCst), 1);
        assert_eq!(state.token_requests.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn token_endpoint_5xx_errors_are_retried_with_token_context() {
        #[derive(Default)]
        struct State {
            base: Mutex<String>,
            manifest_requests: AtomicUsize,
            token_requests: AtomicUsize,
        }

        async fn manifest(AxumState(state): AxumState<Arc<State>>) -> axum::response::Response {
            state.manifest_requests.fetch_add(1, Ordering::SeqCst);
            let base = state.base.lock().expect("state").clone();
            (
                StatusCode::UNAUTHORIZED,
                [(
                    WWW_AUTHENTICATE,
                    format!("Bearer realm=\"{base}/token\",service=\"registry.example\""),
                )],
            )
                .into_response()
        }

        async fn token(AxumState(state): AxumState<Arc<State>>) -> StatusCode {
            state.token_requests.fetch_add(1, Ordering::SeqCst);
            StatusCode::SERVICE_UNAVAILABLE
        }

        let state = Arc::new(State::default());
        let router = Router::new()
            .route("/token", axum::routing::get(token))
            .route("/v2/docker.io/library/demo/manifests/1", any(manifest))
            .with_state(Arc::clone(&state));
        let (base, server) = serve(router).await;
        *state.base.lock().expect("state") = base.clone();
        let client = HttpManifestClient::new(
            RegistryCredentials::default(),
            MirrorRetryPolicy::new(3, Duration::ZERO),
        )
        .expect("client");
        let error = client
            .check_manifest(&resolved_for(&format!("{base}/v2/docker.io")))
            .await
            .expect_err("token endpoint unavailable");
        assert_eq!(error, MirrorError::TokenHttp { status: 503 });
        assert!(
            error
                .to_string()
                .contains("token endpoint returned HTTP 503"),
            "{error}"
        );
        assert_eq!(state.manifest_requests.load(Ordering::SeqCst), 3);
        assert_eq!(state.token_requests.load(Ordering::SeqCst), 3);
        server.abort();
    }
}
