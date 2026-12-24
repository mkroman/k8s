//! The Helm render pipeline.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use tempfile::Builder;

use astrarium_suite::ContentHash;
use astrarium_suite::manifest::RendererKind;
use astrarium_toolchain::command::CommandRunner;

use super::dependencies::{HelmDependencies, helm_spec};
use super::home::HelmHome;
use super::retry::RetryPolicy;
use super::tree;
use crate::chart;
use crate::chart::ChartMetadata;
use crate::error::RenderError;
use crate::output;
use crate::package;
use crate::rendered::RenderedApp;
use crate::renderer::ChartRenderer;
use crate::request::RenderRequest;
use crate::values;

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

    /// Replaces the retry policy used for Helm repository registration and
    /// `helm dependency build`.
    #[must_use]
    pub const fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    async fn render_inner(&self, request: &RenderRequest) -> Result<RenderedApp, RenderError> {
        let work = Builder::new()
            .prefix("astrarium-chart-")
            .tempdir()
            .map_err(|source| RenderError::io(std::env::temp_dir(), source))?;
        let chart_directory = work.path().join("chart");
        tree::copy_directory(&request.source, &chart_directory)?;
        let metadata = ChartMetadata::load(&chart_directory)?;

        let environment = match &self.home {
            Some(home) => home.environment()?,
            None => Vec::new(),
        };

        // Load values before touching the network so a bad values file fails
        // fast instead of after a dependency build.
        let values = values::merged_values(
            request.values.common_values.as_deref(),
            &request.values.values_files,
            &request.values.inline_values,
        )?;
        let values_bytes = serde_json::to_vec(&values)?;
        let values_path = work.path().join("values.json");
        std::fs::write(&values_path, &values_bytes)
            .map_err(|source| RenderError::io(values_path.clone(), source))?;

        let dependencies = HelmDependencies {
            runner: self.runner.as_ref(),
            retry: &self.retry,
            helm_program: &request.toolchain.helm_program,
            timeout: request.toolchain.timeout,
            environment: &environment,
        };
        dependencies
            .register_repositories(&metadata, &request.toolchain.repositories, None)
            .await?;
        dependencies.dependency_build(&chart_directory).await?;

        let template_output = if request.dry_run {
            Some(
                self.template(request, &chart_directory, &values_path, &environment)
                    .await?,
            )
        } else {
            None
        };

        let version =
            chart::resolve_version(&metadata, &chart_directory, request.chart_version.as_ref())?;
        let chart_path = package::package_chart(
            self.runner.as_ref(),
            request,
            &chart_directory,
            &metadata.name,
            &version,
            &environment,
        )
        .await?;
        let chart_files = tree::read_tree(&chart_directory)?;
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
            manifest_count: template_output
                .as_deref()
                .map(output::manifest_count)
                .transpose()?,
        })
    }

    async fn template(
        &self,
        request: &RenderRequest,
        chart_directory: &Path,
        values_path: &Path,
        environment: &[(String, String)],
    ) -> Result<String, RenderError> {
        let command = helm_spec(
            &request.toolchain.helm_program,
            request.toolchain.timeout,
            environment,
        )
        .args(["template", &request.release_name])
        .arg(chart_directory.display().to_string())
        .arg("--namespace")
        .arg(request.namespace.as_str())
        .arg("--values")
        .arg(values_path.display().to_string())
        .arg("--include-crds");
        let output = self.runner.run(command).await?;
        Ok(output.stdout)
    }
}

#[async_trait]
impl ChartRenderer for HelmRenderer {
    async fn render(&self, request: RenderRequest) -> Result<RenderedApp, RenderError> {
        self.render_inner(&request).await
    }
}

fn render_hash(parts: &[(String, Vec<u8>)]) -> Result<ContentHash, RenderError> {
    output::content_hash(
        parts
            .iter()
            .map(|(label, contents)| (label.as_str(), contents.as_slice())),
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::chart;
    use crate::chart::ChartMetadata;
    use crate::testing;

    #[test]
    fn explicit_versions_override_the_chart_version() {
        let metadata = ChartMetadata {
            api_version: Some("v2".to_owned()),
            name: "demo".to_owned(),
            version: Some("9.9.9".to_owned()),
            dependencies: Vec::new(),
        };
        let requested = testing::version("1.2.3");
        assert_eq!(
            chart::resolve_version(&metadata, Path::new("chart"), Some(&requested))
                .expect("version")
                .to_string(),
            "1.2.3"
        );
        assert_eq!(
            chart::resolve_version(&metadata, Path::new("chart"), None)
                .expect("version")
                .to_string(),
            "9.9.9"
        );
    }
}
