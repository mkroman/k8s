//! The local Helm chart repository served to Argo CD.
//!
//! A chart repository is a directory of `.tgz` files plus a generated
//! `index.yaml`. Astrarium binds an ephemeral TCP port, writes the index with
//! the reachable host address, and serves exactly that directory read-only.
//!
//! This module owns the public server lifecycle, configuration and host
//! resolution. HTTP request handling and path security live in `handler`.

mod handler;

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use astrarium_suite::manifest::Manifest;
use astrarium_toolchain::command::{CommandRunner, CommandSpec, RealCommandRunner, Tool};
use astrarium_toolchain::host;

use crate::error::RenderError;

use handler::spawn_server;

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
        let command = CommandSpec::with_program(Tool::Helm, &self.helm_program)
            .args(["repo", "index", &directory.display().to_string()])
            .arg("--url")
            .arg(url)
            .timeout(self.timeout);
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
        let url = format_url(host, address.port())?;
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

/// Resolves the host address advertised to Argo CD.
///
/// The order is: the explicit value, `ASTRARIUM_HOST_IP`, the default-route
/// address reported by `local-ip-address`, then `127.0.0.1`. An explicit value
/// that is not an IP address is an error; the loopback fallback is only used
/// when automatic detection fails.
///
/// # Errors
///
/// Returns [`RenderError::Host`] when an explicit host is not an IP address.
pub fn resolve_host(explicit: Option<&str>) -> Result<IpAddr, RenderError> {
    if let Some(value) = explicit.and_then(host::usable) {
        return parse_host(value);
    }
    if let Ok(value) = std::env::var(host::HOST_IP_ENV)
        && let Some(value) = host::usable(&value)
    {
        return parse_host(value);
    }
    host::local_ip().map_or_else(
        || {
            debug!("could not determine the host address; using loopback");
            Ok(IpAddr::V4(Ipv4Addr::LOCALHOST))
        },
        Ok,
    )
}

fn parse_host(value: &str) -> Result<IpAddr, RenderError> {
    host::parse_ip(value).map_err(|error| render_host_error(value, &error))
}

fn render_host_error(value: &str, error: &host::HostError) -> RenderError {
    RenderError::Host {
        value: value.to_owned(),
        message: error.to_string(),
    }
}

/// Formats a repository URL.
///
/// # Errors
///
/// Returns [`RenderError::Host`] when the host or port cannot be represented
/// in an HTTP URL.
pub(crate) fn format_url(address: IpAddr, port: u16) -> Result<String, RenderError> {
    host::format_http_url(address, port)
        .map_err(|error| render_host_error(&host::format_host(address), &error))
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::Arc;

    use astrarium_test_support::FakeCommandRunner;

    use super::{HttpChartRepository, format_url, resolve_host};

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

    #[test]
    fn formats_ipv4_and_ipv6_urls() {
        assert_eq!(
            format_url(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)), 8080).expect("ipv4 URL"),
            "http://192.0.2.10:8080"
        );
        assert_eq!(
            format_url("::1".parse().expect("ipv6"), 8080).expect("ipv6 URL"),
            "http://[::1]:8080"
        );
    }

    #[test]
    fn explicit_hosts_must_be_ip_addresses() {
        assert_eq!(
            resolve_host(Some("127.0.0.1")).expect("host"),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        let error = resolve_host(Some("example.test")).expect_err("hostname rejected");
        assert!(
            error
                .to_string()
                .contains("expected an IPv4 or IPv6 address"),
            "{error}"
        );
        assert_eq!(
            resolve_host(Some("auto")).expect("auto"),
            resolve_host(None).expect("auto")
        );
    }
}
