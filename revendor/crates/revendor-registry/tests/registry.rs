//! Integration tests against a tiny in-process HTTP/1.1 mock registry.

use std::collections::HashMap;
use std::error::Error;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use revendor_registry::{OciDigest, RegistryClient, RegistryError, RegistryRepository, TagList};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use url::Url;

const MANIFEST_BODY: &str =
    r#"{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[]}"#;

type Handler = dyn Fn(&RecordedRequest, &str) -> MockResponse + Send + Sync;

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: HashMap<String, String>,
}

impl RecordedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn query_value(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

struct MockResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockResponse {
    fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_owned(), value.into()));
        self
    }
}

fn ok(body: impl Into<Vec<u8>>) -> MockResponse {
    MockResponse {
        status: 200,
        headers: Vec::new(),
        body: body.into(),
    }
}

const fn status(code: u16) -> MockResponse {
    MockResponse {
        status: code,
        headers: Vec::new(),
        body: Vec::new(),
    }
}

fn unexpected(path: &str) -> MockResponse {
    let mut response = status(500);
    response.body = format!("unexpected path {path}").into_bytes();
    response
}

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    task: JoinHandle<()>,
}

impl MockServer {
    async fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest, &str) -> MockResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let address = listener.local_addr().expect("mock server address");
        let base_url = format!("http://{address}");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let handler: Arc<Handler> = Arc::new(handler);
        let task_base = base_url.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let _ = serve_connection(stream, &recorded, &handler, &task_base).await;
            }
        });
        Self {
            base_url,
            requests,
            task,
        }
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve_connection(
    mut stream: TcpStream,
    requests: &Arc<Mutex<Vec<RecordedRequest>>>,
    handler: &Arc<Handler>,
    base_url: &str,
) -> io::Result<()> {
    let raw = read_request(&mut stream).await?;
    let request = parse_request(&raw)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed HTTP request"))?;
    let response = handler(&request, base_url);
    requests
        .lock()
        .map_err(|_| io::Error::other("requests lock poisoned"))?
        .push(request);
    write_response(&mut stream, &response).await
}

async fn read_request(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 2048];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") || buffer.len() > 64 * 1024 {
            break;
        }
    }
    Ok(buffer)
}

fn parse_request(buffer: &[u8]) -> Option<RecordedRequest> {
    let text = String::from_utf8_lossy(buffer);
    let mut lines = text.split("\r\n");
    let mut request_line = lines.next()?.split_whitespace();
    let method = request_line.next()?.to_owned();
    let target = request_line.next()?;
    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let url = Url::parse(&format!("http://mock.invalid{target}")).ok()?;
    let query: Vec<(String, String)> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    Some(RecordedRequest {
        method,
        path: url.path().to_owned(),
        query,
        headers,
    })
}

async fn write_response(stream: &mut TcpStream, response: &MockResponse) -> io::Result<()> {
    use std::fmt::Write as _;

    let reason = match response.status {
        200 => "OK",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        _ => "Mock Error",
    };
    let mut head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        response.body.len()
    );
    for (name, value) in &response.headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&response.body).await?;
    stream.flush().await
}

fn assert_manifest_accept(request: &RecordedRequest) -> Result<(), Box<dyn Error>> {
    let accept = request
        .header("accept")
        .ok_or_else(|| io::Error::other("missing Accept header"))?;
    for media_type in [
        "application/vnd.oci.image.index.v1+json",
        "application/vnd.docker.distribution.manifest.list.v2+json",
        "application/vnd.oci.image.manifest.v1+json",
        "application/vnd.docker.distribution.manifest.v2+json",
    ] {
        assert!(accept.contains(media_type), "{accept}");
    }
    Ok(())
}

fn assert_token_request(request: &RecordedRequest) {
    assert_eq!(
        request.header("accept"),
        Some("application/json"),
        "the token request should accept JSON"
    );
    assert_eq!(
        request.query_value("service"),
        Some("mock-registry"),
        "the challenge service should be forwarded to the token endpoint"
    );
    assert_eq!(
        request.query_value("scope"),
        Some("repository:library/nginx:pull"),
        "the challenge scope should be forwarded to the token endpoint"
    );
}

#[tokio::test]
async fn resolves_tag_with_bearer_token_and_caches_it() -> Result<(), Box<dyn Error>> {
    let manifest_digest = OciDigest::sha256(MANIFEST_BODY.as_bytes());
    let manifest_digest_header = manifest_digest.to_string();
    let token_requests = Arc::new(AtomicUsize::new(0));
    let token_counter = Arc::clone(&token_requests);
    let server = MockServer::start(move |request, base| {
        if request.path == "/token" {
            token_counter.fetch_add(1, Ordering::SeqCst);
            if request.header("authorization") != Some("Basic cm9ib3Q6czNjcmV0") {
                return status(403);
            }
            return ok(r#"{"token":"tok-secret"}"#).header("Content-Type", "application/json");
        }
        if request.path == "/v2/library/nginx/manifests/v1.2.3" {
            if request.header("authorization") != Some("Bearer tok-secret") {
                let challenge = format!(
                    "Bearer realm=\"{base}/token\",service=\"mock-registry\",scope=\"repository:library/nginx:pull\""
                );
                return status(401).header("WWW-Authenticate", challenge);
            }
            return ok(MANIFEST_BODY)
                .header(
                    "Content-Type",
                    "application/vnd.oci.image.index.v1+json; charset=utf-8",
                )
                .header("Docker-Content-Digest", manifest_digest_header.clone());
        }
        unexpected(&request.path)
    })
    .await;
    let client = RegistryClient::try_new_with_base_url(server.base_url())?
        .with_basic_auth("robot", "s3cret");
    let debug = format!("{client:?}");
    assert!(!debug.contains("robot"), "{debug}");
    assert!(!debug.contains("s3cret"), "{debug}");

    let repository = RegistryRepository::parse("docker.io/nginx")?;
    let first = client.resolve_tag(&repository, "v1.2.3").await?;
    assert_eq!(first.digest, manifest_digest);
    assert_eq!(
        first.media_type.as_deref(),
        Some("application/vnd.oci.image.index.v1+json")
    );
    assert_eq!(first.size, u64::try_from(MANIFEST_BODY.len())?);

    let second = client.resolve_tag(&repository, "v1.2.3").await?;
    assert_eq!(second, first);
    assert_eq!(
        token_requests.load(Ordering::SeqCst),
        1,
        "the bearer token should be fetched once and then cached"
    );

    let requests = server.requests();
    assert_eq!(
        requests.len(),
        4,
        "each resolution should fetch the manifest once, with one extra challenge and token request"
    );
    assert!(
        requests.iter().all(|request| request.method == "GET"),
        "every registry request should use GET"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/token")
            .count(),
        1,
        "the token endpoint should be called once"
    );
    let manifest_requests: Vec<_> = requests
        .iter()
        .filter(|request| request.path.ends_with("/manifests/v1.2.3"))
        .collect();
    assert_eq!(
        manifest_requests.len(),
        3,
        "the manifest should be requested for the challenge, retry, and cache miss"
    );
    for request in &manifest_requests {
        assert_manifest_accept(request)?;
    }
    let token_request = requests
        .iter()
        .find(|request| request.path == "/token")
        .ok_or_else(|| io::Error::other("missing token request"))?;
    assert_token_request(token_request);
    Ok(())
}

#[tokio::test]
async fn lists_tags_across_link_pages_and_reports_capped_incomplete() -> Result<(), Box<dyn Error>>
{
    let server = MockServer::start(|request, base| {
        if request.path != "/v2/owner/app/tags/list" {
            return unexpected(&request.path);
        }
        match request.query_value("last") {
            None => ok(r#"{"name":"owner/app","tags":["b","a"]}"#)
                .header("Content-Type", "application/json")
                .header(
                    "Link",
                    format!("<{base}/v2/owner/app/tags/list?n=100&last=b>; rel=\"next\""),
                ),
            Some("b") => ok(r#"{"name":"owner/app","tags":["c"]}"#)
                .header("Content-Type", "application/json"),
            Some(other) => unexpected(other),
        }
    })
    .await;
    let client = RegistryClient::try_new_with_base_url(server.base_url())?;
    let repository = RegistryRepository::parse("ghcr.io/owner/app")?;

    let complete = client.list_tags(&repository, 5).await?;
    assert_eq!(
        complete,
        TagList {
            tags: vec!["b".to_owned(), "a".to_owned(), "c".to_owned()],
            complete: true,
        }
    );
    let capped = client.list_tags(&repository, 1).await?;
    assert_eq!(capped.tags, vec!["b".to_owned(), "a".to_owned()]);
    assert!(
        !capped.complete,
        "a capped tag listing must report itself as incomplete"
    );

    let requests = server.requests();
    assert_eq!(
        requests.len(),
        3,
        "the complete listing and capped listing should each fetch their pages"
    );
    assert_eq!(
        requests[0].query_value("n"),
        Some("100"),
        "the first page should request 100 tags"
    );
    assert_eq!(
        requests[1].query_value("last"),
        Some("b"),
        "the next page should continue after the last returned tag"
    );
    assert_eq!(
        requests[2].query_value("last"),
        None,
        "the capped listing should restart from the first page"
    );
    assert!(
        requests
            .iter()
            .all(|request| request.header("accept") == Some("application/json")),
        "every tag listing request should accept JSON"
    );
    Ok(())
}

#[tokio::test]
async fn rejects_unsafe_links_and_maps_status_errors() -> Result<(), Box<dyn Error>> {
    let server = MockServer::start(|request, _base| match request.path.as_str() {
        "/v2/owner/evil/tags/list" => ok(r#"{"tags":["a"]}"#).header(
            "Link",
            "<https://evil.example/v2/owner/evil/tags/list>; rel=\"next\"",
        ),
        "/v2/owner/missing/tags/list" => status(404),
        "/v2/owner/limited/tags/list" => status(429).header("Retry-After", "9"),
        "/v2/owner/empty/tags/list" => ok(r#"{"name":"owner/empty","tags":[]}"#),
        _ => unexpected(&request.path),
    })
    .await;
    let client = RegistryClient::try_new_with_base_url(server.base_url())?;

    let evil = RegistryRepository::parse("ghcr.io/owner/evil")?;
    let error = client
        .list_tags(&evil, 2)
        .await
        .expect_err("foreign link must fail");
    assert!(
        matches!(error, RegistryError::PaginationLink { .. }),
        "a foreign pagination link must be rejected"
    );
    assert_eq!(
        server.requests().len(),
        1,
        "the untrusted next link must not be requested"
    );

    let missing = RegistryRepository::parse("ghcr.io/owner/missing")?;
    assert!(
        matches!(
            client.list_tags(&missing, 2).await,
            Err(RegistryError::NotFound { .. })
        ),
        "a 404 response should map to a typed not-found error"
    );

    let limited = RegistryRepository::parse("ghcr.io/owner/limited")?;
    match client.list_tags(&limited, 2).await {
        Err(RegistryError::RateLimited { retry_after, .. }) => {
            assert_eq!(
                retry_after,
                Some(9),
                "a numeric Retry-After header should be preserved"
            );
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }

    let empty = RegistryRepository::parse("ghcr.io/owner/empty")?;
    assert_eq!(
        client.list_tags(&empty, 2).await?,
        TagList {
            tags: Vec::new(),
            complete: true,
        }
    );
    assert_eq!(
        client.list_tags(&empty, 0).await?,
        TagList {
            tags: Vec::new(),
            complete: false,
        }
    );
    assert_eq!(
        server.requests().len(),
        4,
        "a zero page cap must not send a request"
    );
    Ok(())
}

#[tokio::test]
async fn validates_tag_list_responses_fail_closed() -> Result<(), Box<dyn Error>> {
    let server = MockServer::start(|request, _base| match request.path.as_str() {
        "/v2/owner/invalid/tags/list" => {
            ok(r#"{"name":"owner/invalid","tags":["good","user:secret@host/repo"]}"#)
        }
        "/v2/owner/null/tags/list" => ok(r#"{"name":"owner/null","tags":null}"#),
        "/v2/owner/missing/tags/list" => ok(r#"{"name":"owner/missing"}"#),
        "/v2/owner/nonarray/tags/list" => ok(r#"{"name":"owner/nonarray","tags":"not-an-array"}"#),
        "/v2/owner/mismatch/tags/list" => ok(r#"{"name":"owner/other","tags":[]}"#),
        "/v2/owner/omit-name/tags/list" => ok(r#"{"tags":["a"]}"#),
        _ => unexpected(&request.path),
    })
    .await;
    let client = RegistryClient::try_new_with_base_url(server.base_url())?;

    let invalid = RegistryRepository::parse("ghcr.io/owner/invalid")?;
    let error = client
        .list_tags(&invalid, 2)
        .await
        .expect_err("invalid tag must fail closed");
    assert!(
        matches!(&error, RegistryError::InvalidTag { .. }),
        "{error:?}"
    );
    for rendered in [error.to_string(), format!("{error:?}")] {
        assert!(!rendered.contains("secret"), "{rendered}");
        assert!(!rendered.contains("user"), "{rendered}");
        assert!(!rendered.contains('@'), "{rendered}");
    }

    for name in ["null", "missing"] {
        let repository = RegistryRepository::parse(&format!("ghcr.io/owner/{name}"))?;
        let error = client
            .list_tags(&repository, 2)
            .await
            .expect_err("missing or null tags must fail closed");
        assert!(
            matches!(&error, RegistryError::MalformedTagList { .. }),
            "{name}: {error:?}"
        );
    }

    let nonarray = RegistryRepository::parse("ghcr.io/owner/nonarray")?;
    assert!(
        matches!(
            client.list_tags(&nonarray, 2).await,
            Err(RegistryError::Json { .. })
        ),
        "a non-array tags field must fail JSON decoding"
    );

    let mismatch = RegistryRepository::parse("ghcr.io/owner/mismatch")?;
    match client.list_tags(&mismatch, 2).await {
        Err(RegistryError::TagListNameMismatch { expected, actual }) => {
            assert_eq!(expected, "owner/mismatch");
            assert_eq!(actual, "owner/other");
        }
        other => panic!("expected TagListNameMismatch, got {other:?}"),
    }

    let omit_name = RegistryRepository::parse("ghcr.io/owner/omit-name")?;
    assert_eq!(
        client.list_tags(&omit_name, 2).await?,
        TagList {
            tags: vec!["a".to_owned()],
            complete: true,
        }
    );
    Ok(())
}

#[tokio::test]
async fn prefers_body_media_type_and_falls_back_to_content_type() -> Result<(), Box<dyn Error>> {
    let server = MockServer::start(|request, _base| match request.path.as_str() {
        "/v2/owner/app/manifests/index" => {
            ok(MANIFEST_BODY).header("Content-Type", "application/json")
        }
        "/v2/owner/app/manifests/fallback" => ok(r#"{"schemaVersion":2,"manifests":[]}"#).header(
            "Content-Type",
            "application/vnd.oci.image.manifest.v1+json; charset=utf-8",
        ),
        _ => unexpected(&request.path),
    })
    .await;
    let client = RegistryClient::try_new_with_base_url(server.base_url())?;
    let repository = RegistryRepository::parse("ghcr.io/owner/app")?;

    let index = client.resolve_tag(&repository, "index").await?;
    assert_eq!(
        index.media_type.as_deref(),
        Some("application/vnd.oci.image.index.v1+json")
    );

    let fallback = client.resolve_tag(&repository, "fallback").await?;
    assert_eq!(
        fallback.media_type.as_deref(),
        Some("application/vnd.oci.image.manifest.v1+json")
    );
    Ok(())
}

#[tokio::test]
async fn rejects_digest_mismatches_and_verifies_requested_digests() -> Result<(), Box<dyn Error>> {
    let computed = OciDigest::sha256(MANIFEST_BODY.as_bytes());
    let wrong_header = format!("sha256:{}", "0".repeat(64));
    let other_digest = format!("sha256:{}", "1".repeat(64));
    let wrong_header_handler = wrong_header.clone();
    let computed_handler = computed.clone();
    let other_handler = other_digest.clone();
    let server = MockServer::start(move |request, _base| {
        if request.path == "/v2/owner/app/manifests/v1" {
            return ok(MANIFEST_BODY)
                .header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
                .header("Docker-Content-Digest", wrong_header_handler.clone());
        }
        if request.path == format!("/v2/owner/app/manifests/{computed_handler}") {
            return ok(MANIFEST_BODY)
                .header("Content-Type", "application/vnd.oci.image.manifest.v1+json");
        }
        if request.path == format!("/v2/owner/app/manifests/{other_handler}") {
            return ok(MANIFEST_BODY)
                .header("Content-Type", "application/vnd.oci.image.manifest.v1+json");
        }
        unexpected(&request.path)
    })
    .await;
    let client = RegistryClient::try_new_with_base_url(server.base_url())?;
    let repository = RegistryRepository::parse("ghcr.io/owner/app")?;

    let error = client
        .resolve_tag(&repository, "v1")
        .await
        .expect_err("mismatched header must fail");
    match error {
        RegistryError::DigestMismatch {
            repository: error_repository,
            reference,
            expected,
            actual,
        } => {
            assert_eq!(error_repository, "owner/app");
            assert_eq!(reference, "v1");
            assert_eq!(expected, wrong_header);
            assert_eq!(actual, computed.to_string());
        }
        other => panic!("expected DigestMismatch, got {other:?}"),
    }

    let resolved = client.resolve_digest(&repository, &computed).await?;
    assert_eq!(resolved.digest, computed);
    assert_eq!(
        resolved.media_type.as_deref(),
        Some("application/vnd.oci.image.index.v1+json")
    );

    let other: OciDigest = other_digest.parse()?;
    let error = client.resolve_digest(&repository, &other).await;
    assert!(
        matches!(error, Err(RegistryError::DigestMismatch { .. })),
        "requested digest mismatch must fail: {error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn retries_once_and_does_not_leak_tokens() -> Result<(), Box<dyn Error>> {
    let token_requests = Arc::new(AtomicUsize::new(0));
    let token_counter = Arc::clone(&token_requests);
    let server = MockServer::start(move |request, base| {
        if request.path == "/token" {
            token_counter.fetch_add(1, Ordering::SeqCst);
            return ok(r#"{"token":"","access_token":"tok-super-secret"}"#)
                .header("Content-Type", "application/json");
        }
        if request.path == "/v2/owner/app/manifests/v1" {
            return status(401).header(
                "WWW-Authenticate",
                format!("Bearer realm=\"{base}/token\",service=\"mock\""),
            );
        }
        unexpected(&request.path)
    })
    .await;
    let client = RegistryClient::try_new_with_base_url(server.base_url())?;
    let repository = RegistryRepository::parse("ghcr.io/owner/app")?;
    let error = client
        .resolve_tag(&repository, "v1")
        .await
        .expect_err("second 401 must fail");
    assert!(
        matches!(&error, RegistryError::AccessDenied { status: 401, .. }),
        "a second 401 response should map to access denied"
    );
    let message = error.to_string();
    assert!(!message.contains("tok-super-secret"), "{message}");
    assert_eq!(
        token_requests.load(Ordering::SeqCst),
        1,
        "the client must not retry the token endpoint after a second 401"
    );
    let manifest_requests = server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/manifests/v1"))
        .count();
    assert_eq!(manifest_requests, 2, "client must retry exactly once");
    Ok(())
}

#[tokio::test]
async fn refreshes_stale_cached_token_after_401_and_parses_compound_challenge()
-> Result<(), Box<dyn Error>> {
    let token_requests = Arc::new(AtomicUsize::new(0));
    let expired = Arc::new(AtomicBool::new(false));
    let token_counter = Arc::clone(&token_requests);
    let current_counter = Arc::clone(&token_requests);
    let expired_flag = Arc::clone(&expired);
    let server = MockServer::start(move |request, base| {
        if request.path == "/token" {
            let number = token_counter.fetch_add(1, Ordering::SeqCst) + 1;
            return ok(format!(r#"{{"token":"tok-{number}"}}"#))
                .header("Content-Type", "application/json");
        }
        if request.path == "/v2/owner/app/manifests/v1" {
            let current = current_counter.load(Ordering::SeqCst);
            let expected = format!("Bearer tok-{current}");
            let header = request.header("authorization");
            if header == Some(expected.as_str())
                && !(expired_flag.load(Ordering::SeqCst) && current == 1)
            {
                return ok(MANIFEST_BODY)
                    .header("Content-Type", "application/json")
                    .header("Docker-Content-Digest", OciDigest::sha256(MANIFEST_BODY.as_bytes()).to_string());
            }
            return status(401).header(
                "WWW-Authenticate",
                format!(
                    "Basic realm=\"Registry\", Bearer realm=\"{base}/token\",service=\"mock\",scope=\"repository:owner/app:pull,repository:owner/app:push\""
                ),
            );
        }
        unexpected(&request.path)
    })
    .await;
    let client = RegistryClient::try_new_with_base_url(server.base_url())?;
    let repository = RegistryRepository::parse("ghcr.io/owner/app")?;

    client.resolve_tag(&repository, "v1").await?;
    assert_eq!(token_requests.load(Ordering::SeqCst), 1);

    expired.store(true, Ordering::SeqCst);
    client.resolve_tag(&repository, "v1").await?;
    assert_eq!(
        token_requests.load(Ordering::SeqCst),
        2,
        "stale cached token must be refreshed after 401"
    );

    let requests = server.requests();
    let token_requests_recorded: Vec<_> = requests
        .iter()
        .filter(|request| request.path == "/token")
        .collect();
    assert_eq!(token_requests_recorded.len(), 2);
    for request in token_requests_recorded {
        assert_eq!(
            request.query_value("scope"),
            Some("repository:owner/app:pull,repository:owner/app:push")
        );
    }
    let manifest_requests = requests
        .iter()
        .filter(|request| request.path.ends_with("/manifests/v1"))
        .count();
    assert_eq!(manifest_requests, 4);
    Ok(())
}

#[tokio::test]
async fn token_endpoint_errors_redact_basic_credentials() -> Result<(), Box<dyn Error>> {
    let server = MockServer::start(|request, base| {
        if request.path == "/token" {
            return status(403);
        }
        if request.path == "/v2/owner/app/manifests/v1" {
            return status(401).header(
                "WWW-Authenticate",
                format!("Bearer realm=\"{base}/token\",service=\"mock\""),
            );
        }
        unexpected(&request.path)
    })
    .await;
    let client = RegistryClient::try_new_with_base_url(server.base_url())?
        .with_basic_auth("robot", "s3cret");
    let repository = RegistryRepository::parse("ghcr.io/owner/app")?;
    let error = client
        .resolve_tag(&repository, "v1")
        .await
        .expect_err("token endpoint denial must fail");
    assert!(
        matches!(&error, RegistryError::AccessDenied { status: 403, .. }),
        "a token endpoint 403 should map to access denied"
    );
    for rendered in [error.to_string(), format!("{error:?}")] {
        assert!(!rendered.contains("robot"), "{rendered}");
        assert!(!rendered.contains("s3cret"), "{rendered}");
    }
    Ok(())
}

#[tokio::test]
async fn concurrent_challenges_share_one_token_refresh() -> Result<(), Box<dyn Error>> {
    let token_requests = Arc::new(AtomicUsize::new(0));
    let token_counter = Arc::clone(&token_requests);
    let server = MockServer::start(move |request, base| {
        if request.path == "/token" {
            token_counter.fetch_add(1, Ordering::SeqCst);
            return ok(r#"{"token":"tok-shared"}"#)
                .header("Content-Type", "application/json");
        }
        if request.path == "/v2/owner/app/manifests/v1" {
            if request.header("authorization") != Some("Bearer tok-shared") {
                return status(401).header(
                    "WWW-Authenticate",
                    format!(
                        "Bearer realm=\"{base}/token\",service=\"mock\",scope=\"repository:owner/app:pull\""
                    ),
                );
            }
            return ok(MANIFEST_BODY)
                .header("Content-Type", "application/json")
                .header("Docker-Content-Digest", OciDigest::sha256(MANIFEST_BODY.as_bytes()).to_string());
        }
        unexpected(&request.path)
    })
    .await;
    let client = RegistryClient::try_new_with_base_url(server.base_url())?;
    let repository = RegistryRepository::parse("ghcr.io/owner/app")?;
    let (left, right) = tokio::join!(
        client.resolve_tag(&repository, "v1"),
        client.resolve_tag(&repository, "v1")
    );
    left?;
    right?;
    assert_eq!(token_requests.load(Ordering::SeqCst), 1);
    Ok(())
}
