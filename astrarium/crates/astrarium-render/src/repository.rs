//! The local Helm chart repository served to Argo CD.
//!
//! A chart repository is a directory of `.tgz` files plus a generated
//! `index.yaml`. Astrarium binds an ephemeral TCP port, writes the index with
//! the reachable host address, and serves exactly that directory read-only.
//!
//! This module owns the public server lifecycle and configuration. HTTP
//! request handling and path security live in `handler`; host resolution and
//! URL formatting live in `host`.

mod handler;
mod host;

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use astrarium_suite::manifest::Manifest;
use astrarium_toolchain::command::{CommandRunner, RealCommandRunner, Tool};

use crate::error::RenderError;
use crate::helm::helm_spec;

use handler::spawn_server;

pub use host::resolve_host;

/// A chart repository served over HTTP for Argo CD.
#[derive(Debug)]
pub struct ServedChartRepository {
    /// The repository URL, for example `http://192.0.2.10:41234`.
    pub url: String,
    /// The host address embedded in [`Self::url`].
    pub host: IpAddr,
    /// The bound TCP port.
    pub port: u16,
    /// The directory served by the repository.
    pub directory: PathBuf,
    /// A cancellation token that stops the server.
    pub shutdown: CancellationToken,
}

impl ServedChartRepository {
    /// Stops the HTTP server.
    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }

    /// Returns the URL of a packaged chart in this repository.
    #[must_use]
    pub fn chart_url(&self, chart: &str, version: &str) -> String {
        format!("{}/{chart}-{version}.tgz", self.url)
    }
}

/// The production chart repository server.
pub struct HttpChartRepository {
    runner: Arc<dyn CommandRunner>,
    host: Option<String>,
    bind: SocketAddr,
    helm_program: String,
    timeout: Duration,
}

impl fmt::Debug for HttpChartRepository {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HttpChartRepository")
            .field("host", &self.host)
            .field("bind", &self.bind)
            .field("helm_program", &self.helm_program)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl HttpChartRepository {
    /// Creates a repository server that uses the ambient Helm executable.
    #[must_use]
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            runner,
            host: None,
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            helm_program: Tool::Helm.default_program().to_owned(),
            timeout: Duration::from_secs(300),
        }
    }

    /// Builds a server from manifest render settings.
    ///
    /// The Helm executable and render timeout are taken from the manifest. A
    /// non-`auto` `registry.host` is used as the advertised host, which lets a
    /// suite pin the address kind nodes must use; otherwise
    /// `ASTRARIUM_HOST_IP` and automatic detection apply.
    #[must_use]
    pub fn for_manifest(runner: Arc<dyn CommandRunner>, manifest: &Manifest) -> Self {
        let mut server = Self::new(runner)
            .with_helm_program(manifest.render.helm.clone())
            .with_timeout(manifest.render.timeout.get());
        if !manifest.registry.host.eq_ignore_ascii_case("auto")
            && !manifest.registry.host.trim().is_empty()
        {
            server = server.with_host(manifest.registry.host.clone());
        }
        server
    }

    /// Overrides the host address advertised to Argo CD.
    ///
    /// Pass the manifest's registry or chart repository host here. The
    /// `ASTRARIUM_HOST_IP` environment variable is used when this is unset.
    #[must_use]
    pub fn with_host(mut self, host: impl Into<String>) -> Self {
        self.host = Some(host.into());
        self
    }

    /// Overrides the bind address. The default is `0.0.0.0:0`.
    #[must_use]
    pub const fn with_bind(mut self, bind: SocketAddr) -> Self {
        self.bind = bind;
        self
    }

    /// Overrides the Helm executable used for `helm repo index`.
    #[must_use]
    pub fn with_helm_program(mut self, program: impl Into<String>) -> Self {
        self.helm_program = program.into();
        self
    }

    /// Overrides the `helm repo index` timeout.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Indexes `directory` for the bound URL and serves it on an ephemeral
    /// port.
    ///
    /// Call this after every chart has been packaged: `helm repo index` is run
    /// once and later packages are not added to `index.yaml` automatically.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] when the directory cannot be resolved, the
    /// socket cannot be bound, or `helm repo index` fails.
    pub async fn serve(&self, directory: PathBuf) -> Result<ServedChartRepository, RenderError> {
        self.serve_with_index(&directory).await
    }

    /// Writes `index.yaml` for `http://host:port`.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] when `helm repo index` fails.
    pub async fn index(&self, directory: &Path, url: &str) -> Result<(), RenderError> {
        let command = helm_spec(&self.helm_program, self.timeout, &[])
            .args(["repo", "index", &directory.display().to_string()])
            .arg("--url")
            .arg(url);
        self.runner.run(command).await?;
        Ok(())
    }

    /// Serves a directory without rewriting `index.yaml`.
    ///
    /// This is useful for callers that already generated the index and for
    /// tests that do not want to invoke Helm.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] when the directory cannot be resolved or the
    /// socket cannot be bound.
    pub async fn serve_static(
        &self,
        directory: &Path,
    ) -> Result<ServedChartRepository, RenderError> {
        let bound = self.bind_repository(directory).await?;
        debug!(
            url = %bound.url,
            directory = %bound.root.display(),
            "serving Helm chart repository"
        );
        Ok(bound.serve())
    }

    /// Binds, writes `index.yaml` for the bound URL and serves the directory.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] when the directory cannot be resolved, the
    /// socket cannot be bound, or `helm repo index` fails.
    pub async fn serve_with_index(
        &self,
        directory: &Path,
    ) -> Result<ServedChartRepository, RenderError> {
        let bound = self.bind_repository(directory).await?;
        self.index(&bound.root, &bound.url).await?;
        debug!(
            url = %bound.url,
            directory = %bound.root.display(),
            "serving indexed Helm chart repository"
        );
        Ok(bound.serve())
    }

    async fn bind_repository(&self, directory: &Path) -> Result<BoundRepository, RenderError> {
        std::fs::create_dir_all(directory).map_err(|source| RenderError::io(directory, source))?;
        let root = std::fs::canonicalize(directory)
            .map_err(|source| RenderError::io(directory, source))?;
        let listener =
            TcpListener::bind(self.bind)
                .await
                .map_err(|source| RenderError::Listen {
                    address: self.bind.to_string(),
                    source,
                })?;
        let address = listener
            .local_addr()
            .map_err(|source| RenderError::Listen {
                address: self.bind.to_string(),
                source,
            })?;
        let host = resolve_host(self.host.as_deref())?;
        let url = host::format_url(host, address.port())?;
        Ok(BoundRepository {
            listener,
            root,
            host,
            port: address.port(),
            url,
        })
    }
}

/// A repository socket that is bound and ready to serve.
struct BoundRepository {
    listener: TcpListener,
    root: PathBuf,
    host: IpAddr,
    port: u16,
    url: String,
}

impl BoundRepository {
    fn serve(self) -> ServedChartRepository {
        let shutdown = spawn_server(self.listener, self.root.clone());
        ServedChartRepository {
            url: self.url,
            host: self.host,
            port: self.port,
            directory: self.root,
            shutdown,
        }
    }
}

impl Default for HttpChartRepository {
    fn default() -> Self {
        Self::new(Arc::new(RealCommandRunner))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use astrarium_test_support::FakeCommandRunner;

    use super::HttpChartRepository;

    #[tokio::test]
    async fn serve_creates_the_directory_and_indexes_it() {
        let parent = tempfile::tempdir().expect("tempdir");
        let directory = parent.path().join("nested/repository");
        let runner = Arc::new(FakeCommandRunner::new());
        let server = HttpChartRepository::new(runner.clone())
            .with_host("127.0.0.1")
            .serve(directory.clone())
            .await
            .expect("server");

        assert!(server.directory.is_absolute());
        assert_eq!(
            server.directory,
            std::fs::canonicalize(&directory).expect("canonical directory")
        );
        assert_eq!(runner.calls().len(), 1);
        assert_eq!(
            runner.calls()[0].args,
            vec![
                "repo".to_owned(),
                "index".to_owned(),
                server.directory.display().to_string(),
                "--url".to_owned(),
                server.url.clone(),
            ]
        );
        server.shutdown();
    }
}
