//! HTTP request handling and path security for the chart repository server.
//!
//! The server exposes only regular files inside the repository root. Request
//! paths are rejected unless every component is normal, and resolved files are
//! canonicalized and checked against the root before they are read.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::warn;

#[derive(Clone)]
struct RepositoryState {
    root: Arc<PathBuf>,
}

#[must_use]
pub(super) fn spawn_server(listener: TcpListener, root: PathBuf) -> CancellationToken {
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    let state = RepositoryState {
        root: Arc::new(root),
    };
    let router = Router::new()
        .route("/", routing::get(index_file))
        .route("/{*path}", routing::get(repository_file))
        .with_state(state);

    tokio::spawn(async move {
        let result = axum::serve(listener, router)
            .with_graceful_shutdown(async move { token.cancelled().await })
            .await;
        if let Err(error) = result {
            warn!(%error, "chart repository server stopped with an error");
        }
    });
    shutdown
}

async fn index_file(State(state): State<RepositoryState>) -> Response {
    read_repository_file(&state.root, Path::new("index.yaml")).await
}

async fn repository_file(
    State(state): State<RepositoryState>,
    AxumPath(path): AxumPath<String>,
) -> Response {
    let Some(relative) = sanitize_relative_path(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    read_repository_file(&state.root, &relative).await
}

fn sanitize_relative_path(value: &str) -> Option<PathBuf> {
    let mut relative = PathBuf::new();
    for component in Path::new(value).components() {
        match component {
            Component::Normal(part) => relative.push(part),
            // Reject absolute paths, `.` and any `..` traversal outright.
            _ => return None,
        }
    }
    if relative.as_os_str().is_empty() {
        None
    } else {
        Some(relative)
    }
}

async fn read_repository_file(root: &Path, relative: &Path) -> Response {
    let candidate = root.join(relative);
    let Ok(canonical) = tokio::fs::canonicalize(&candidate).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !canonical.starts_with(root) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(metadata) = tokio::fs::metadata(&canonical).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !metadata.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(contents) = tokio::fs::read(&canonical).await else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let mut response = Response::new(Body::from(contents));
    *response.status_mut() = StatusCode::OK;
    if let Ok(value) = HeaderValue::from_str(content_type(&canonical)) {
        response.headers_mut().insert(header::CONTENT_TYPE, value);
    }
    response
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(OsStr::to_str) {
        Some("yaml" | "yml") => "text/yaml; charset=utf-8",
        Some("tgz") => "application/gzip",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};
    use std::path::{Path, PathBuf};

    use axum::http::{StatusCode, header};
    use reqwest::Client;

    use crate::repository::HttpChartRepository;

    #[tokio::test]
    async fn serves_only_the_repository_directory() {
        let parent = tempfile::tempdir().expect("tempdir");
        let directory = parent.path().join("repository");
        std::fs::create_dir_all(&directory).expect("repository");
        std::fs::write(
            directory.join("index.yaml"),
            "apiVersion: v1\nentries: {}\n",
        )
        .expect("index");
        std::fs::write(directory.join("demo-0.1.0.tgz"), b"chart bytes").expect("chart");
        std::fs::write(parent.path().join("outside.yaml"), "secret: true\n").expect("outside");

        let server = HttpChartRepository::default()
            .with_host("127.0.0.1")
            .serve_static(&directory)
            .await
            .expect("server");
        assert_eq!(server.host, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_ne!(server.port, 0);
        assert_eq!(server.url, format!("http://127.0.0.1:{}", server.port));

        let client = Client::new();
        let index = client
            .get(format!("{}/index.yaml", server.url))
            .send()
            .await
            .expect("index request");
        assert_eq!(index.status(), StatusCode::OK);
        assert!(
            index
                .text()
                .await
                .expect("index body")
                .contains("apiVersion: v1")
        );

        let chart = client
            .get(server.chart_url("demo", "0.1.0"))
            .send()
            .await
            .expect("chart request");
        assert_eq!(chart.status(), StatusCode::OK);
        assert_eq!(chart.headers()[header::CONTENT_TYPE], "application/gzip");
        assert_eq!(
            chart.bytes().await.expect("chart body").as_ref(),
            b"chart bytes"
        );

        let root = client
            .get(format!("{}/", server.url))
            .send()
            .await
            .expect("root request");
        assert_eq!(root.status(), StatusCode::OK);

        let traversal = client
            .get(format!("{}/%2e%2e%2foutside.yaml", server.url))
            .send()
            .await
            .expect("traversal request");
        assert_eq!(traversal.status(), StatusCode::NOT_FOUND);

        let missing = client
            .get(format!("{}/missing.yaml", server.url))
            .send()
            .await
            .expect("missing request");
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);

        server.shutdown();
    }

    #[test]
    fn sanitizes_relative_paths() {
        assert_eq!(
            super::sanitize_relative_path("charts/demo-0.1.0.tgz"),
            Some(PathBuf::from("charts/demo-0.1.0.tgz"))
        );
        assert!(super::sanitize_relative_path("../index.yaml").is_none());
        assert!(super::sanitize_relative_path("/etc/passwd").is_none());
        assert!(super::sanitize_relative_path("./index.yaml").is_none());
        assert!(super::sanitize_relative_path("").is_none());
    }

    #[test]
    fn maps_file_extensions_to_content_types() {
        assert_eq!(
            super::content_type(Path::new("index.yaml")),
            "text/yaml; charset=utf-8"
        );
        assert_eq!(
            super::content_type(Path::new("values.yml")),
            "text/yaml; charset=utf-8"
        );
        assert_eq!(
            super::content_type(Path::new("demo-0.1.0.tgz")),
            "application/gzip"
        );
        assert_eq!(
            super::content_type(Path::new("metadata.json")),
            "application/json"
        );
        assert_eq!(
            super::content_type(Path::new("README")),
            "application/octet-stream"
        );
    }
}
