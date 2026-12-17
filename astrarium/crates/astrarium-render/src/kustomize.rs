//! Kustomize rendering through a generated wrapper chart.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};
use tempfile::Builder;

use astrarium_suite::BoxFuture;
use astrarium_suite::manifest::RendererKind;
use astrarium_suite::{AppName, ChartVersion};
use astrarium_toolchain::command::{CommandRunner, CommandSpec, Tool};

use crate::error::RenderError;
use crate::output;
use crate::package;
use crate::rendered;
use crate::rendered::RenderedApp;
use crate::renderer::ChartRenderer;
use crate::request::RenderRequest;

/// The template file that copies the pre-rendered manifests verbatim.
///
/// `Files.Get` returns the file contents as a string; Helm renders that string
/// as part of the wrapper template without evaluating it as a template again.
pub const WRAPPER_CHART_TEMPLATE: &str = "{{ .Files.Get \"manifests.yaml\" }}";

const WRAPPER_MANIFESTS: &str = "manifests.yaml";
const WRAPPER_TEMPLATE_DIRECTORY: &str = "templates";
const WRAPPER_TEMPLATE_FILE: &str = "manifests.yaml";

/// Returns the wrapper chart name for an app.
#[must_use]
pub fn wrapper_chart_name(app: &AppName) -> String {
    format!("astrarium-{app}")
}

/// A generated wrapper chart on disk.
#[derive(Clone, Debug)]
pub struct WrapperChart {
    /// The chart directory.
    pub directory: PathBuf,
    /// The chart name.
    pub name: String,
    /// The chart version.
    pub version: ChartVersion,
    /// The number of Kubernetes objects in `manifests.yaml`.
    pub manifest_count: usize,
}

/// Writes a wrapper chart containing already rendered Kubernetes manifests.
///
/// The wrapper contains:
///
/// - `Chart.yaml` with the `astrarium-<app>` name and an exact semantic
///   version;
/// - `manifests.yaml` with the rendered YAML;
/// - `templates/manifests.yaml` containing exactly
///   [`WRAPPER_CHART_TEMPLATE`].
///
/// # Errors
///
/// Returns [`RenderError`] when the manifests are not valid Kubernetes YAML or
/// the files cannot be written.
pub fn write_wrapper_chart(
    directory: &Path,
    app: &AppName,
    version: &ChartVersion,
    manifests: &str,
) -> Result<WrapperChart, RenderError> {
    let count = output::manifest_count(manifests)?;
    let name = wrapper_chart_name(app);
    let template_directory = directory.join(WRAPPER_TEMPLATE_DIRECTORY);
    std::fs::create_dir_all(&template_directory)
        .map_err(|source| RenderError::io(&template_directory, source))?;

    let chart_yaml = format!(
        "apiVersion: v2\nname: {name}\ndescription: Rendered Kustomize manifests for {app}\ntype: application\nversion: {version}\n"
    );
    write_file(&directory.join("Chart.yaml"), chart_yaml.as_bytes())?;
    write_file(&directory.join(WRAPPER_MANIFESTS), manifests.as_bytes())?;
    write_file(
        &template_directory.join(WRAPPER_TEMPLATE_FILE),
        WRAPPER_CHART_TEMPLATE.as_bytes(),
    )?;

    Ok(WrapperChart {
        directory: directory.to_path_buf(),
        name,
        version: version.clone(),
        manifest_count: count,
    })
}

fn write_file(path: &Path, contents: &[u8]) -> Result<(), RenderError> {
    std::fs::write(path, contents).map_err(|source| RenderError::io(path, source))
}

/// Renders Kustomize directories and wraps the result in a Helm chart.
pub struct KustomizeRenderer {
    runner: Arc<dyn CommandRunner>,
}

impl fmt::Debug for KustomizeRenderer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("KustomizeRenderer")
            .finish_non_exhaustive()
    }
}

impl KustomizeRenderer {
    /// Creates a Kustomize renderer.
    #[must_use]
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }

    async fn render_inner(&self, request: &RenderRequest) -> Result<RenderedApp, RenderError> {
        let build =
            CommandSpec::with_program(Tool::Kustomize, &request.toolchain.kustomize_program)
                .args(["build", &request.source.display().to_string()])
                .args(request.toolchain.kustomize_args.iter().cloned())
                .timeout(request.toolchain.timeout);
        let rendered = self.runner.run(build).await?;

        let version = request
            .chart_version
            .clone()
            .unwrap_or_else(rendered::default_chart_version);
        let work = Builder::new()
            .prefix("astrarium-wrapper-")
            .tempdir()
            .map_err(|source| RenderError::io(std::env::temp_dir(), source))?;
        let wrapper = write_wrapper_chart(
            &work.path().join("wrapper"),
            &request.app,
            &version,
            &rendered.stdout,
        )?;

        let chart_path = package::package_chart(
            self.runner.as_ref(),
            request,
            &wrapper.directory,
            &wrapper.name,
            &version,
            &[],
        )
        .await?;
        let hash_parts = [
            ("chart-name".to_owned(), wrapper.name.clone().into_bytes()),
            ("chart-version".to_owned(), version.to_string().into_bytes()),
            ("rendered".to_owned(), rendered.stdout.as_bytes().to_vec()),
        ];
        let hash = output::content_hash(
            hash_parts
                .iter()
                .map(|(label, contents)| (label.as_str(), contents.as_slice())),
        )?;

        Ok(RenderedApp {
            app: request.app.clone(),
            renderer: RendererKind::Kustomize,
            chart_name: wrapper.name,
            chart_version: version,
            chart_path,
            values: Value::Object(Map::new()),
            content_hash: hash,
            manifest_count: Some(wrapper.manifest_count),
        })
    }
}

impl ChartRenderer for KustomizeRenderer {
    fn render(&self, request: RenderRequest) -> BoxFuture<'_, Result<RenderedApp, RenderError>> {
        Box::pin(async move { self.render_inner(&request).await })
    }
}
