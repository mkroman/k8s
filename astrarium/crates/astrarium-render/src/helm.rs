//! Helm chart rendering.
//!
//! The root module owns [`HelmRenderer`] and its render pipeline. The isolated
//! repository home lives in `home`, retry policy in `retry`, and chart tree
//! filesystem helpers in `tree`.

mod home;
mod retry;
mod tree;

pub use home::HelmHome;
pub use retry::RetryPolicy;

use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tracing::{debug, warn};

use astrarium_suite::BoxFuture;
use astrarium_suite::ContentHash;
use astrarium_suite::manifest::RendererKind;
use astrarium_toolchain::command::{CommandOutput, CommandRunner, CommandSpec, Tool};

use crate::chart::{ChartMetadata, repositories_for_chart, resolve_version};
use crate::error::RenderError;
use crate::output::{content_hash, manifest_count};
use crate::package::package_chart;
use crate::rendered::RenderedApp;
use crate::renderer::ChartRenderer;
use crate::request::RenderRequest;
use crate::values::merged_values;

use retry::is_retryable;
use tree::{copy_directory, read_tree};

/// Renders Helm charts by copying them to a temporary directory, building
/// dependencies and packaging them.
pub struct HelmRenderer {
    runner: Arc<dyn CommandRunner>,
    retry: RetryPolicy,
    home: Option<HelmHome>,
}

impl fmt::Debug for HelmRenderer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HelmRenderer")
            .field("retry", &self.retry)
            .field("home", &self.home)
            .finish_non_exhaustive()
    }
}

impl HelmRenderer {
    /// Creates a renderer that uses the ambient Helm repository configuration.
    #[must_use]
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            runner,
            retry: RetryPolicy::default(),
            home: None,
        }
    }

    /// Uses an isolated Helm repository configuration and cache.
    #[must_use]
    pub fn with_home(mut self, home: HelmHome) -> Self {
        self.home = Some(home);
        self
    }

    /// Replaces the `helm dependency build` retry policy.
    #[must_use]
    pub const fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    async fn render_inner(&self, request: &RenderRequest) -> Result<RenderedApp, RenderError> {
        let work = tempfile::Builder::new()
            .prefix("astrarium-chart-")
            .tempdir()
            .map_err(|source| RenderError::io(std::env::temp_dir(), source))?;
        let chart_directory = work.path().join("chart");
        copy_directory(&request.source, &chart_directory)?;
        let metadata = ChartMetadata::load(&chart_directory)?;

        let environment = match &self.home {
            Some(home) => home.environment()?,
            None => Vec::new(),
        };

        // Load values before touching the network so a bad values file fails
        // fast instead of after a dependency build.
        let values = merged_values(
            request.values.common_values.as_deref(),
            &request.values.values_files,
            &request.values.inline_values,
        )?;
        let values_bytes = serde_json::to_vec(&values)?;
        let values_path = work.path().join("values.json");
        std::fs::write(&values_path, &values_bytes)
            .map_err(|source| RenderError::io(values_path.clone(), source))?;

        self.register_repositories(request, &metadata, &environment)
            .await?;
        self.dependency_build(request, &chart_directory, &environment)
            .await?;

        let template_output = if request.dry_run {
            Some(
                self.template(request, &chart_directory, &values_path, &environment)
                    .await?,
            )
        } else {
            None
        };

        let version = resolve_version(&metadata, &chart_directory, request.chart_version.as_ref())?;
        let chart_path = package_chart(
            self.runner.as_ref(),
            request,
            &chart_directory,
            &metadata.name,
            &version,
            &environment,
        )
        .await?;
        let chart_files = read_tree(&chart_directory)?;
        let mut parts = vec![
            ("chart-name".to_owned(), metadata.name.as_bytes().to_vec()),
            ("chart-version".to_owned(), version.to_string().into_bytes()),
            ("values".to_owned(), values_bytes),
        ];
        parts.extend(
            chart_files
                .into_iter()
                .map(|(path, contents)| (format!("chart:{path}"), contents)),
        );
        if let Some(output) = &template_output {
            parts.push(("rendered".to_owned(), output.as_bytes().to_vec()));
        }
        let hash = render_hash(&parts)?;

        Ok(RenderedApp {
            app: request.app.clone(),
            renderer: RendererKind::Helm,
            chart_name: metadata.name,
            chart_version: version,
            chart_path,
            values,
            content_hash: hash,
            manifest_count: template_output.as_deref().map(manifest_count).transpose()?,
        })
    }

    async fn register_repositories(
        &self,
        request: &RenderRequest,
        metadata: &ChartMetadata,
        environment: &[(String, String)],
    ) -> Result<(), RenderError> {
        let repositories = repositories_for_chart(metadata, &request.toolchain.repositories);
        for repository in repositories {
            let is_declared = request
                .toolchain
                .repositories
                .iter()
                .any(|candidate| candidate.url == repository.url);
            debug!(
                repository = %repository.name,
                url = %repository.url,
                "registering Helm repository"
            );
            let mut command =
                CommandSpec::with_program(Tool::Helm, &request.toolchain.helm_program)
                    .args([
                        "repo",
                        "add",
                        &repository.name,
                        &repository.url,
                        "--force-update",
                    ])
                    // Repository index downloads are small; do not let a black-holed
                    // endpoint consume the full render timeout on every retry.
                    .timeout(request.toolchain.timeout.min(Duration::from_secs(30)));
            for (key, value) in environment {
                command = command.env(key.clone(), value.clone());
            }
            match self.run_with_retries(command).await {
                Ok(_) => {}
                Err(error) if is_declared => return Err(error),
                Err(error) => {
                    // Helm can still download a direct URL dependency when the
                    // repository index cannot be registered; the dependency
                    // build below decides whether that was fatal.
                    warn!(
                        repository = %repository.name,
                        %error,
                        "could not register inferred Helm repository"
                    );
                }
            }
        }
        Ok(())
    }

    async fn dependency_build(
        &self,
        request: &RenderRequest,
        chart_directory: &Path,
        environment: &[(String, String)],
    ) -> Result<(), RenderError> {
        let mut command = CommandSpec::with_program(Tool::Helm, &request.toolchain.helm_program)
            .args([
                "dependency",
                "build",
                &chart_directory.display().to_string(),
            ])
            .timeout(request.toolchain.timeout);
        for (key, value) in environment {
            command = command.env(key.clone(), value.clone());
        }
        self.run_with_retries(command).await.map(|_| ())
    }

    async fn template(
        &self,
        request: &RenderRequest,
        chart_directory: &Path,
        values_path: &Path,
        environment: &[(String, String)],
    ) -> Result<String, RenderError> {
        let mut command = CommandSpec::with_program(Tool::Helm, &request.toolchain.helm_program)
            .args(["template", &request.release_name])
            .arg(chart_directory.display().to_string())
            .arg("--namespace")
            .arg(request.namespace.as_str())
            .arg("--values")
            .arg(values_path.display().to_string())
            .arg("--include-crds")
            .timeout(request.toolchain.timeout);
        for (key, value) in environment {
            command = command.env(key.clone(), value.clone());
        }
        let output = self.runner.run(command).await?;
        Ok(output.stdout)
    }

    async fn run_with_retries(&self, command: CommandSpec) -> Result<CommandOutput, RenderError> {
        let attempts = self.retry.attempts.max(1);
        let mut attempt = 1;
        loop {
            match self.runner.run(command.clone()).await {
                Ok(output) => return Ok(output),
                Err(error) if attempt < attempts && is_retryable(&error) => {
                    let delay = self.retry.backoff(attempt);
                    warn!(
                        attempt,
                        attempts,
                        delay = ?delay,
                        %error,
                        "Helm command failed; retrying"
                    );
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                }
                Err(error) => return Err(RenderError::Command(error)),
            }
        }
    }
}

impl ChartRenderer for HelmRenderer {
    fn render(&self, request: RenderRequest) -> BoxFuture<'_, Result<RenderedApp, RenderError>> {
        Box::pin(async move { self.render_inner(&request).await })
    }
}

fn render_hash(parts: &[(String, Vec<u8>)]) -> Result<ContentHash, RenderError> {
    content_hash(
        parts
            .iter()
            .map(|(label, contents)| (label.as_str(), contents.as_slice())),
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::chart::{ChartMetadata, resolve_version};
    use crate::testing::version;

    #[test]
    fn explicit_versions_override_the_chart_version() {
        let metadata = ChartMetadata {
            api_version: Some("v2".to_owned()),
            name: "demo".to_owned(),
            version: Some("9.9.9".to_owned()),
            dependencies: Vec::new(),
        };
        let requested = version("1.2.3");
        assert_eq!(
            resolve_version(&metadata, Path::new("chart"), Some(&requested))
                .expect("version")
                .to_string(),
            "1.2.3"
        );
        assert_eq!(
            resolve_version(&metadata, Path::new("chart"), None)
                .expect("version")
                .to_string(),
            "9.9.9"
        );
    }
}
