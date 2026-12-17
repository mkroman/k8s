//! Render requests and their resolution from manifest entries.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use astrarium_suite::manifest;
use astrarium_suite::manifest::{AppSpec, HelmRepository, Manifest, RendererKind};
use astrarium_suite::{AppName, ChartVersion, NamespaceName};

use crate::error::RenderError;

/// External toolchain settings shared by every render request.
///
/// The settings come from the manifest's `[render]` table and the app's
/// Kustomize options. They are bundled so a request carries them as one
/// replaceable unit instead of five unrelated fields.
#[derive(Clone, Debug)]
pub struct RenderToolchain {
    /// The `helm` executable.
    pub helm_program: String,
    /// The `kustomize` executable.
    pub kustomize_program: String,
    /// Extra arguments passed to `kustomize build`.
    pub kustomize_args: Vec<String>,
    /// Repositories that must be registered before `helm dependency build`.
    pub repositories: Vec<HelmRepository>,
    /// The timeout for each external command.
    pub timeout: Duration,
}

impl Default for RenderToolchain {
    fn default() -> Self {
        Self {
            helm_program: "helm".to_owned(),
            kustomize_program: "kustomize".to_owned(),
            kustomize_args: Vec::new(),
            repositories: Vec::new(),
            timeout: Duration::from_secs(600),
        }
    }
}

/// Helm values inputs merged in order before rendering.
///
/// The bundled fields are merged by [`merged_values`](crate::merged_values):
/// the shared file first, then the listed files in order, then the inline
/// values. They travel together so a request carries the whole values input as
/// one replaceable unit instead of three unrelated fields.
#[derive(Clone, Debug)]
pub struct RenderValues {
    /// A values file shared by several apps, merged before `values_files`.
    pub common_values: Option<PathBuf>,
    /// Helm values files, merged in order.
    pub values_files: Vec<PathBuf>,
    /// Inline values, merged last.
    pub inline_values: Value,
}

impl Default for RenderValues {
    fn default() -> Self {
        Self {
            common_values: None,
            values_files: Vec::new(),
            inline_values: Value::Null,
        }
    }
}

/// A request to render one app into a Helm chart.
#[derive(Clone, Debug)]
pub struct RenderRequest {
    /// The app name.
    pub app: AppName,
    /// The chart or Kustomize source directory.
    pub source: PathBuf,
    /// The renderer.
    pub renderer: RendererKind,
    /// The values inputs, merged in merge order before rendering.
    pub values: RenderValues,
    /// The directory that receives the packaged chart.
    pub output_dir: PathBuf,
    /// The packaged chart version. `None` uses the chart's own version, or
    /// [`default_chart_version`](crate::default_chart_version) for generated
    /// wrappers.
    pub chart_version: Option<ChartVersion>,
    /// The Helm release name.
    pub release_name: String,
    /// The namespace passed to `helm template --namespace`.
    ///
    /// This is the app namespace unless [`RenderConfig::namespace`] overrides
    /// it. The field is not derived from the manifest directly: it is resolved
    /// once in [`RenderRequest::from_manifest`].
    ///
    /// [`RenderConfig::namespace`]: astrarium_suite::manifest::RenderConfig::namespace
    pub namespace: NamespaceName,
    /// Run `helm template` and validate its output before packaging.
    pub dry_run: bool,
    /// The external toolchain settings shared by every render request.
    pub toolchain: RenderToolchain,
}

impl RenderRequest {
    /// Builds a render request from a manifest entry.
    ///
    /// Repository-relative paths are resolved through
    /// [`Manifest::resolve_path`]. A listed values file that does not exist
    /// at the repository root is also looked up relative to the chart, which
    /// matches the per-chart `values-kind.yaml` convention. When a Kustomize
    /// source has a `overlays/kind` directory, that overlay is rendered
    /// instead of the base source.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] when a path escapes the project root or the
    /// source does not exist.
    pub fn from_manifest(
        manifest: &Manifest,
        app: &AppSpec,
        output_dir: PathBuf,
    ) -> Result<Self, RenderError> {
        let chart_source = manifest.resolve_path(&app.source)?;
        let mut source = chart_source.clone();
        if app.renderer == RendererKind::Kustomize
            && let Some(overlay) = manifest::kind_overlay(&source)
        {
            source = overlay;
        }
        if !source.exists() {
            return Err(RenderError::MissingSource { path: source });
        }

        let values_files = app
            .values
            .iter()
            .map(|path| resolve_values_file(manifest, &chart_source, path))
            .collect::<Result<Vec<_>, _>>()?;
        let common_values = app
            .common_values
            .as_ref()
            .map(|path| manifest.resolve_path(path))
            .transpose()?;
        let inline_values = Value::Object(
            app.inline_values
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        );

        Ok(Self {
            app: app.name.clone(),
            source,
            renderer: app.renderer,
            values: RenderValues {
                common_values,
                values_files,
                inline_values,
            },
            output_dir,
            chart_version: None,
            release_name: app.release_name().to_owned(),
            namespace: manifest
                .render
                .namespace
                .clone()
                .unwrap_or_else(|| app.namespace.clone()),
            dry_run: manifest.render.dry_run,
            toolchain: RenderToolchain {
                helm_program: manifest.render.helm.clone(),
                kustomize_program: manifest.render.kustomize.clone(),
                kustomize_args: app.kustomize.build_args.clone(),
                repositories: manifest.helm_repositories.clone(),
                timeout: manifest.render.timeout.get(),
            },
        })
    }
}

fn resolve_values_file(
    manifest: &Manifest,
    chart_source: &Path,
    path: &Path,
) -> Result<PathBuf, RenderError> {
    let from_root = manifest.resolve_path(path)?;
    if from_root.exists() || path.is_absolute() {
        return Ok(from_root);
    }
    let from_chart = chart_source.join(path);
    if from_chart.exists() {
        Ok(from_chart)
    } else {
        Ok(from_root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_resolves_chart_relative_values_and_kind_overlays() {
        let directory = tempfile::tempdir().expect("tempdir");
        let chart = directory.path().join("chart");
        std::fs::create_dir_all(chart.join("templates")).expect("chart");
        std::fs::write(
            chart.join("Chart.yaml"),
            "apiVersion: v2\nname: chart\nversion: 0.1.0\n",
        )
        .expect("Chart.yaml");
        std::fs::write(chart.join("values-kind.yaml"), "replicas: 1\n").expect("values");
        let overlay = directory.path().join("overlay/overlays/kind");
        std::fs::create_dir_all(&overlay).expect("overlay");
        std::fs::write(
            overlay.join("kustomization.yaml"),
            "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n",
        )
        .expect("kustomization");
        std::fs::write(directory.path().join("common.yaml"), "global: {}\n").expect("common");

        let source = r#"
[project]
name = "test"
root = "."

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []

[[projects]]
name = "chart"
source_repositories = ["*"]
destinations = [{ namespace = "chart" }]

[[projects]]
name = "overlay"
source_repositories = ["*"]
destinations = [{ namespace = "overlay" }]

[[namespaces]]
name = "chart"

[[namespaces]]
name = "overlay"

[[apps]]
name = "chart"
namespace = "chart"
source = "chart"
common_values = "common.yaml"
values = ["values-kind.yaml"]

[[apps]]
name = "overlay"
namespace = "overlay"
source = "overlay"
renderer = "kustomize"
"#;
        let manifest = Manifest::from_toml_str(source, directory.path()).expect("manifest");
        let request = RenderRequest::from_manifest(
            &manifest,
            manifest.app("chart").expect("chart app"),
            directory.path().join("out"),
        )
        .expect("request");
        assert_eq!(
            request.values.values_files,
            vec![chart.join("values-kind.yaml")]
        );
        assert_eq!(
            request.values.common_values,
            Some(directory.path().join("common.yaml"))
        );

        let kustomize = RenderRequest::from_manifest(
            &manifest,
            manifest.app("overlay").expect("overlay app"),
            directory.path().join("out"),
        )
        .expect("request");
        assert_eq!(kustomize.source, overlay);
    }

    #[test]
    fn request_bundles_the_values_inputs() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_minimal_chart(directory.path());
        std::fs::write(directory.path().join("common.yaml"), "global: {}\n").expect("common");
        std::fs::write(directory.path().join("base.yaml"), "replicas: 1\n").expect("base");
        std::fs::write(directory.path().join("overlay.yaml"), "replicas: 2\n").expect("overlay");

        let source = r#"
[project]
name = "test"
root = "."

[[projects]]
name = "chart"
source_repositories = ["*"]
destinations = [{ namespace = "chart" }]

[[namespaces]]
name = "chart"

[[apps]]
name = "chart"
namespace = "chart"
source = "chart"
common_values = "common.yaml"
values = ["base.yaml", "overlay.yaml"]
inline_values = { enabled = true, replicas = 3 }
"#;
        let manifest = Manifest::from_toml_str(source, directory.path()).expect("manifest");
        let request = RenderRequest::from_manifest(
            &manifest,
            manifest.app("chart").expect("chart app"),
            directory.path().join("out"),
        )
        .expect("request");

        assert_eq!(
            request.values.common_values,
            Some(directory.path().join("common.yaml"))
        );
        assert_eq!(
            request.values.values_files,
            vec![
                directory.path().join("base.yaml"),
                directory.path().join("overlay.yaml"),
            ]
        );
        assert_eq!(
            request.values.inline_values,
            serde_json::json!({"enabled": true, "replicas": 3})
        );
    }

    fn chart_manifest(extra: &str) -> String {
        format!(
            r#"
[project]
name = "test"
root = "."

[[projects]]
name = "chart"
source_repositories = ["*"]
destinations = [{{ namespace = "chart" }}]

[[namespaces]]
name = "chart"

[[apps]]
name = "chart"
namespace = "chart"
source = "chart"
{extra}
"#
        )
    }

    fn write_minimal_chart(directory: &Path) {
        let chart = directory.join("chart");
        std::fs::create_dir_all(chart.join("templates")).expect("templates");
        std::fs::write(
            chart.join("Chart.yaml"),
            "apiVersion: v2\nname: chart\nversion: 0.1.0\n",
        )
        .expect("Chart.yaml");
    }

    #[test]
    fn request_defaults_to_the_app_namespace() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_minimal_chart(directory.path());
        let manifest =
            Manifest::from_toml_str(&chart_manifest(""), directory.path()).expect("manifest");
        let request = RenderRequest::from_manifest(
            &manifest,
            manifest.app("chart").expect("chart app"),
            directory.path().join("out"),
        )
        .expect("request");
        assert_eq!(request.namespace.as_str(), "chart");
    }

    #[test]
    fn request_uses_the_render_namespace_override() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_minimal_chart(directory.path());
        let manifest = Manifest::from_toml_str(
            &chart_manifest("[render]\nnamespace = \"custom\"\n"),
            directory.path(),
        )
        .expect("manifest");
        let request = RenderRequest::from_manifest(
            &manifest,
            manifest.app("chart").expect("chart app"),
            directory.path().join("out"),
        )
        .expect("request");
        assert_eq!(request.namespace.as_str(), "custom");
    }

    #[test]
    fn request_bundles_the_toolchain_settings() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_minimal_chart(directory.path());
        let source = r#"
[project]
name = "test"
root = "."

[render]
helm = "/opt/tools/helm"
kustomize = "/opt/tools/kustomize"
timeout = "90s"

[[projects]]
name = "chart"
source_repositories = ["*"]
destinations = [{ namespace = "chart" }]

[[namespaces]]
name = "chart"

[[helm_repositories]]
name = "internal"
url = "https://charts.example.test"

[[apps]]
name = "chart"
namespace = "chart"
source = "chart"
renderer = "kustomize"

[apps.kustomize]
build_args = ["--load-restrictor", "none"]
"#;
        let manifest = Manifest::from_toml_str(source, directory.path()).expect("manifest");
        let request = RenderRequest::from_manifest(
            &manifest,
            manifest.app("chart").expect("chart app"),
            directory.path().join("out"),
        )
        .expect("request");

        assert_eq!(request.toolchain.helm_program, "/opt/tools/helm");
        assert_eq!(request.toolchain.kustomize_program, "/opt/tools/kustomize");
        assert_eq!(
            request.toolchain.kustomize_args,
            vec!["--load-restrictor".to_owned(), "none".to_owned()]
        );
        assert_eq!(request.toolchain.repositories.len(), 1);
        assert_eq!(request.toolchain.repositories[0].name, "internal");
        assert_eq!(
            request.toolchain.repositories[0].url,
            "https://charts.example.test"
        );
        assert_eq!(request.toolchain.timeout, Duration::from_secs(90));
    }
}
