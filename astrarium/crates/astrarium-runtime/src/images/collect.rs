//! Rendering selected apps and collecting their container images.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use tracing::debug;

use astrarium_render::{
    HelmHome, PreparedChart, RenderError, RenderRequest, TemplateRenderer, TemplateRequest,
    merged_values,
};
use astrarium_suite::manifest::{AppSpec, Manifest, RendererKind, UpgradeSpec};
use astrarium_suite::plan::Plan;
use astrarium_suite::split_kubernetes_documents;
use astrarium_toolchain::command::{CommandRunner, CommandSpec, Tool};

use crate::run::RunError;
use crate::upgrade::disable_e2e;

/// Collects the images rendered by the selected apps and their configured
/// upgrade baselines.
///
/// Helm apps are rendered through [`TemplateRenderer`] with an isolated Helm
/// state using the same merged values as the run renderer. Kustomize apps run
/// `kustomize build` against the same kind-overlay source that
/// [`RenderRequest::from_manifest`] selects.
///
/// # Errors
///
/// Returns [`RunError`] when a selected app is missing from the manifest, a
/// chart or overlay cannot be rendered, a values file is invalid, or rendered
/// output is not valid Kubernetes YAML.
pub(crate) async fn collect_app_images(
    manifest: &Manifest,
    plan: &Plan,
    runner: Arc<dyn CommandRunner>,
) -> Result<BTreeSet<String>, RunError> {
    let mut images = BTreeSet::new();
    let mut helm_renderer: Option<TemplateRenderer> = None;
    let mut prepared_charts: BTreeMap<PathBuf, PreparedChart> = BTreeMap::new();

    for planned in &plan.apps {
        let app = manifest
            .app(planned.name.as_str())
            .ok_or_else(|| RunError::MissingApp(planned.name.to_string()))?;
        let request = RenderRequest::from_manifest(manifest, app, PathBuf::new())?;
        match request.renderer {
            RendererKind::Helm => {
                if helm_renderer.is_none() {
                    let renderer = TemplateRenderer::new(Arc::clone(&runner))
                        .with_home(HelmHome::temporary()?)
                        .with_helm_program(request.toolchain.helm_program.clone())
                        .with_repositories(request.toolchain.repositories.clone())
                        .with_timeout(request.toolchain.timeout);
                    helm_renderer = Some(renderer);
                }
                let renderer = helm_renderer.as_ref().ok_or_else(|| {
                    RunError::Config("Helm renderer was not initialized".to_owned())
                })?;
                let prepared = if let Some(prepared) = prepared_charts.get(&request.source) {
                    prepared.clone()
                } else {
                    let prepared = renderer.prepare_chart(&request.source).await?;
                    prepared_charts.insert(request.source.clone(), prepared.clone());
                    prepared
                };
                let values = merged_values(
                    request.values.common_values.as_deref(),
                    &request.values.values_files,
                    &request.values.inline_values,
                )?;
                let raw = renderer
                    .render(&prepared, &template_request(&request, values))
                    .await?;
                images.extend(extract_images_from_yaml(&raw.raw_yaml)?);
                collect_upgrade_baseline_images(
                    manifest,
                    app,
                    &request,
                    &prepared,
                    renderer,
                    &mut images,
                )
                .await?;
            }
            RendererKind::Kustomize => {
                let spec = CommandSpec::with_program(
                    Tool::Kustomize,
                    &request.toolchain.kustomize_program,
                )
                .arg("build")
                .arg(request.source.display().to_string())
                .args(request.toolchain.kustomize_args.iter().cloned())
                .timeout(request.toolchain.timeout);
                let output = runner
                    .run(spec)
                    .await
                    .map_err(|error| RunError::Render(error.into()))?;
                images.extend(extract_images_from_yaml(&output.stdout)?);
                if app
                    .upgrade
                    .as_ref()
                    .is_some_and(|upgrade| upgrade.enabled && !upgrade.from_values.is_empty())
                {
                    debug!(
                        app = %app.name,
                        "skipping upgrade baseline image collection for a non-Helm app"
                    );
                }
            }
        }
    }
    Ok(images)
}

async fn collect_upgrade_baseline_images(
    manifest: &Manifest,
    app: &AppSpec,
    request: &RenderRequest,
    prepared: &PreparedChart,
    renderer: &TemplateRenderer,
    images: &mut BTreeSet<String>,
) -> Result<(), RunError> {
    let Some(upgrade) = app.upgrade.as_ref() else {
        return Ok(());
    };
    if !upgrade.enabled || upgrade.from_values.is_empty() {
        return Ok(());
    }
    let values = baseline_values(manifest, app, request, upgrade)?;
    let raw = renderer
        .render(prepared, &template_request(request, values))
        .await?;
    images.extend(extract_images_from_yaml(&raw.raw_yaml)?);
    Ok(())
}

fn template_request(request: &RenderRequest, values: Value) -> TemplateRequest {
    TemplateRequest {
        release_name: request.release_name.clone(),
        namespace: request.namespace.as_str().to_owned(),
        values_files: Vec::new(),
        inline_values: Some(values),
        api_versions: Vec::new(),
        include_crds: true,
        extra_args: Vec::new(),
    }
}

/// Computes the merged values for an upgrade baseline.
///
/// The baseline uses the app's common values, values files and `from_values`
/// appended in order, with the app's inline values last and `e2e.enabled`
/// turned off to match the rollout preparation in
/// `upgrade/rollout/prepare.rs`.
fn baseline_values(
    manifest: &Manifest,
    app: &AppSpec,
    request: &RenderRequest,
    upgrade: &UpgradeSpec,
) -> Result<Value, RunError> {
    let mut values_files = request.values.values_files.clone();
    for from_values in &upgrade.from_values {
        values_files.push(manifest.resolve_path(&app.source.join(from_values))?);
    }
    let inline_values = disable_e2e(request.values.inline_values.clone());
    Ok(merged_values(
        request.values.common_values.as_deref(),
        &values_files,
        &inline_values,
    )?)
}

/// Extracts every string `image` value from rendered Kubernetes YAML.
///
/// Non-string `image` values such as mappings are ignored, and duplicate
/// references across containers and documents are deduplicated.
///
/// # Errors
///
/// Returns [`RenderError`] when the rendered stream is not valid Kubernetes
/// YAML.
pub(crate) fn extract_images_from_yaml(source: &str) -> Result<BTreeSet<String>, RenderError> {
    let documents = split_kubernetes_documents(source).map_err(RenderError::from)?;
    let mut images = BTreeSet::new();
    for document in &documents {
        extract_images(document, &mut images);
    }
    Ok(images)
}

fn extract_images(value: &Value, images: &mut BTreeSet<String>) {
    match value {
        Value::Object(object) => {
            if let Some(Value::String(image)) = object.get("image") {
                let image = image.trim();
                if !image.is_empty() {
                    images.insert(image.to_owned());
                }
            }
            for child in object.values() {
                extract_images(child, images);
            }
        }
        Value::Array(items) => {
            for item in items {
                extract_images(item, images);
            }
        }
        _ => {}
    }
}

/// Explicit kind node images and whether every effective node is covered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NodeImages {
    /// Distinct explicit node image references.
    pub(crate) images: BTreeSet<String>,
    /// True when an override or every explicit node entry supplies an image.
    pub(crate) complete: bool,
    /// Number of effective nodes without an explicit image when incomplete.
    pub(crate) missing_nodes: usize,
}

/// Collects the explicit kind node images for the effective kind config.
///
/// `cluster.node_image` overrides every per-node `image` in the kind config and
/// is always complete. Otherwise distinct `nodes[].image` strings from
/// `cluster.kind_config` are returned together with whether every node has an
/// explicit image. A config without explicit node images returns an empty set
/// with `complete = false`.
///
/// # Errors
///
/// Returns [`RunError`] when the kind config path cannot be resolved or read,
/// the document is invalid YAML, or a node image is not a string.
pub(crate) fn collect_node_images(manifest: &Manifest) -> Result<NodeImages, RunError> {
    if let Some(image) = manifest.cluster.node_image.as_deref() {
        let image = image.trim();
        if image.is_empty() {
            return Err(RunError::Config(
                "cluster.node_image must not be empty".to_owned(),
            ));
        }
        return Ok(NodeImages {
            images: BTreeSet::from([image.to_owned()]),
            complete: true,
            missing_nodes: 0,
        });
    }
    let Some(kind_config) = &manifest.cluster.kind_config else {
        return Ok(NodeImages {
            images: BTreeSet::new(),
            complete: false,
            missing_nodes: 1,
        });
    };
    let path = manifest.resolve_path(kind_config)?;
    let source = std::fs::read_to_string(&path).map_err(|source| RunError::io(&path, source))?;
    let document: yaml_serde::Value = yaml_serde::from_str(&source)
        .map_err(|error| RunError::Config(format!("invalid {}: {error}", path.display())))?;
    let root = document.as_mapping().ok_or_else(|| {
        RunError::Config(format!(
            "invalid {}: the kind configuration must be a YAML mapping",
            path.display()
        ))
    })?;
    let Some(nodes) = root.get("nodes") else {
        return Ok(NodeImages {
            images: BTreeSet::new(),
            complete: false,
            missing_nodes: 1,
        });
    };
    let nodes = nodes.as_sequence().ok_or_else(|| {
        RunError::Config(format!(
            "invalid {}: nodes must be a YAML sequence",
            path.display()
        ))
    })?;
    if nodes.is_empty() {
        return Ok(NodeImages {
            images: BTreeSet::new(),
            complete: false,
            missing_nodes: 1,
        });
    }
    let mut images = BTreeSet::new();
    let mut missing_nodes = 0_usize;
    for (index, node) in nodes.iter().enumerate() {
        let node = node.as_mapping().ok_or_else(|| {
            RunError::Config(format!(
                "invalid {}: node {index} must be a YAML mapping",
                path.display()
            ))
        })?;
        match node.get("image") {
            None | Some(yaml_serde::Value::Null) => missing_nodes += 1,
            Some(yaml_serde::Value::String(image)) => {
                let image = image.trim();
                if image.is_empty() {
                    missing_nodes += 1;
                } else {
                    images.insert(image.to_owned());
                }
            }
            Some(_) => {
                return Err(RunError::Config(format!(
                    "invalid {}: node {index} image must be a string",
                    path.display()
                )));
            }
        }
    }
    Ok(NodeImages {
        complete: missing_nodes == 0 && !images.is_empty(),
        images,
        missing_nodes,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;

    use astrarium_suite::manifest::Manifest;
    use astrarium_suite::plan::{Plan, PlannedApp, SelectionReason};
    use astrarium_suite::{AppName, Revision};
    use astrarium_test_support::FakeCommandRunner;
    use serde_json::Value;

    use super::*;

    fn plan_for(apps: &[&str]) -> Plan {
        Plan {
            base: None,
            head: Revision::new("head").expect("revision"),
            apps: apps
                .iter()
                .map(|name| PlannedApp {
                    name: AppName::new(*name).expect("app name"),
                    reason: SelectionReason::Explicit,
                    wave: 0,
                    requires: Vec::new(),
                })
                .collect(),
        }
    }

    fn manifest_source(cluster_extra: &str, apps_extra: &str) -> String {
        format!(
            r#"
[project]
name = "test"
root = "."

[cluster]
{cluster_extra}

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []

[[projects]]
name = "demo"
destinations = [{{ namespace = "demo" }}]

[[namespaces]]
name = "demo"

[[apps]]
name = "demo"
namespace = "demo"
project = "demo"
source = "demo"
{apps_extra}
"#
        )
    }

    fn fake_chart(root: &Path) -> PathBuf {
        let chart = root.join("demo");
        fs::create_dir_all(chart.join("templates")).expect("chart");
        fs::write(
            chart.join("Chart.yaml"),
            "apiVersion: v2\nname: demo\nversion: 0.1.0\n",
        )
        .expect("Chart.yaml");
        chart
    }

    fn deployment_yaml(image: &str) -> String {
        format!(
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: demo\nspec:\n  template:\n    spec:\n      containers:\n        - name: app\n          image: {image}\n"
        )
    }

    #[test]
    fn extracts_only_string_image_values_and_deduplicates() {
        let yaml = r"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: demo
spec:
  template:
    spec:
      initContainers:
        - name: init
          image: ghcr.io/example/init:1
      containers:
        - name: app
          image: docker.io/library/app:1
        - name: sidecar
          image: docker.io/library/app:1
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: config
data:
  image: not-a-container-image-value
---
apiVersion: example.test/v1
kind: Weird
spec:
  image:
    repository: nested
    tag: should-not-appear
  nested:
    image: registry.k8s.io/pause:3.10
";
        let images = extract_images_from_yaml(yaml).expect("images");
        assert_eq!(
            images,
            BTreeSet::from([
                "docker.io/library/app:1".to_owned(),
                "ghcr.io/example/init:1".to_owned(),
                "not-a-container-image-value".to_owned(),
                "registry.k8s.io/pause:3.10".to_owned(),
            ])
        );
    }

    #[test]
    fn ignores_mapping_image_values() {
        let yaml = r"
apiVersion: v1
kind: Pod
metadata:
  name: demo
spec:
  containers:
    - name: app
      image:
        repository: demo
        tag: should-not-appear
";
        let images = extract_images_from_yaml(yaml).expect("images");
        assert!(images.is_empty(), "{images:?}");
    }

    #[test]
    fn node_images_prefer_override_and_dedupe_kind_config() {
        let directory = tempfile::tempdir().expect("tempdir");
        fs::write(
            directory.path().join("kind.yaml"),
            r"
kind: Cluster
apiVersion: kind.x-k8s.io/v1alpha4
nodes:
  - role: control-plane
    image: kindest/node:v1.37.0
  - role: worker
    image: kindest/node:v1.37.0
  - role: worker
    image: kindest/node:v1.37.0
",
        )
        .expect("kind config");
        let manifest = Manifest::from_toml_str(
            &manifest_source("kind_config = \"kind.yaml\"", ""),
            directory.path(),
        )
        .expect("manifest");
        let collected = collect_node_images(&manifest).expect("node images");
        assert_eq!(
            collected.images,
            BTreeSet::from(["kindest/node:v1.37.0".to_owned()])
        );
        assert!(collected.complete);
        assert_eq!(collected.missing_nodes, 0);

        let override_manifest = Manifest::from_toml_str(
            &manifest_source(
                "kind_config = \"kind.yaml\"\nnode_image = \"kindest/node:v9.9.9\"",
                "",
            ),
            directory.path(),
        )
        .expect("manifest");
        let collected = collect_node_images(&override_manifest).expect("node images");
        assert_eq!(
            collected.images,
            BTreeSet::from(["kindest/node:v9.9.9".to_owned()])
        );
        assert!(collected.complete);
    }

    #[test]
    fn node_images_report_partial_explicit_configuration() {
        let directory = tempfile::tempdir().expect("tempdir");
        fs::write(
            directory.path().join("kind.yaml"),
            "kind: Cluster\napiVersion: kind.x-k8s.io/v1alpha4\nnodes:\n  - role: control-plane\n    image: kindest/node:v1\n  - role: worker\n",
        )
        .expect("kind config");
        let manifest = Manifest::from_toml_str(
            &manifest_source("kind_config = \"kind.yaml\"", ""),
            directory.path(),
        )
        .expect("manifest");
        let collected = collect_node_images(&manifest).expect("node images");
        assert_eq!(
            collected.images,
            BTreeSet::from(["kindest/node:v1".to_owned()])
        );
        assert!(!collected.complete);
        assert_eq!(collected.missing_nodes, 1);
    }

    #[test]
    fn node_images_skip_when_none_are_explicit() {
        let directory = tempfile::tempdir().expect("tempdir");
        fs::write(
            directory.path().join("kind.yaml"),
            "kind: Cluster\napiVersion: kind.x-k8s.io/v1alpha4\nnodes:\n  - role: control-plane\n",
        )
        .expect("kind config");
        let manifest = Manifest::from_toml_str(
            &manifest_source("kind_config = \"kind.yaml\"", ""),
            directory.path(),
        )
        .expect("manifest");
        let collected = collect_node_images(&manifest).expect("node images");
        assert!(collected.images.is_empty());
        assert!(!collected.complete);
        assert_eq!(collected.missing_nodes, 1);

        let manifest =
            Manifest::from_toml_str(&manifest_source("", ""), directory.path()).expect("manifest");
        let collected = collect_node_images(&manifest).expect("node images");
        assert!(collected.images.is_empty());
        assert!(!collected.complete);
        assert_eq!(collected.missing_nodes, 1);
    }

    #[test]
    fn baseline_values_append_from_values_and_disable_e2e() {
        let directory = tempfile::tempdir().expect("tempdir");
        let chart = fake_chart(directory.path());
        fs::write(
            directory.path().join("common.yaml"),
            "image:\n  repository: docker.io/library/demo\n",
        )
        .expect("common");
        fs::write(chart.join("values-kind.yaml"), "image:\n  tag: current\n").expect("kind values");
        fs::write(
            chart.join("values-upgrade-from.yaml"),
            "image:\n  tag: previous\n",
        )
        .expect("upgrade values");
        let source = manifest_source(
            "",
            r#"common_values = "common.yaml"
values = ["values-kind.yaml"]
inline_values = { e2e = { enabled = true, probeImage = "busybox:1.37" } }
upgrade = { from_values = ["values-upgrade-from.yaml"] }"#,
        );
        let manifest = Manifest::from_toml_str(&source, directory.path()).expect("manifest");
        let app = manifest.app("demo").expect("app");
        let request =
            RenderRequest::from_manifest(&manifest, app, PathBuf::new()).expect("request");
        let upgrade = app.upgrade.as_ref().expect("upgrade");

        let current = merged_values(
            request.values.common_values.as_deref(),
            &request.values.values_files,
            &request.values.inline_values,
        )
        .expect("current values");
        assert_eq!(current["image"]["tag"], "current");
        assert_eq!(current["e2e"]["enabled"], true);

        let baseline = baseline_values(&manifest, app, &request, upgrade).expect("baseline");
        assert_eq!(baseline["image"]["repository"], "docker.io/library/demo");
        assert_eq!(baseline["image"]["tag"], "previous");
        assert_eq!(baseline["e2e"]["enabled"], false);
        assert_eq!(baseline["e2e"]["probeImage"], "busybox:1.37");
    }

    #[tokio::test]
    async fn collects_current_and_upgrade_baseline_images_from_helm() {
        let directory = tempfile::tempdir().expect("tempdir");
        let chart = fake_chart(directory.path());
        fs::write(
            chart.join("values-upgrade-from.yaml"),
            "image:\n  tag: previous\n",
        )
        .expect("upgrade values");
        let manifest = Manifest::from_toml_str(
            &manifest_source(
                "",
                r#"upgrade = { from_values = ["values-upgrade-from.yaml"] }"#,
            ),
            directory.path(),
        )
        .expect("manifest");
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_output_for(
            "--namespace",
            deployment_yaml("docker.io/library/demo:current"),
        );
        runner.push_output_for(
            "--namespace",
            deployment_yaml("docker.io/library/demo:previous"),
        );
        let images = collect_app_images(&manifest, &plan_for(&["demo"]), runner.clone())
            .await
            .expect("images");
        assert_eq!(
            images,
            BTreeSet::from([
                "docker.io/library/demo:current".to_owned(),
                "docker.io/library/demo:previous".to_owned(),
            ])
        );
        let template_calls = runner.count_calls_containing("--namespace");
        assert_eq!(template_calls, 2);
        assert!(runner.calls().iter().all(|call| {
            call.tool() != Some(Tool::Helm) || !call.args.iter().any(|arg| arg == "--set")
        }));
    }

    #[tokio::test]
    async fn kustomize_collection_builds_the_kind_overlay() {
        let directory = tempfile::tempdir().expect("tempdir");
        let overlay = directory.path().join("demo/overlays/kind");
        fs::create_dir_all(&overlay).expect("overlay");
        fs::write(
            overlay.join("kustomization.yaml"),
            "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n",
        )
        .expect("kustomization");
        let source = manifest_source("", "renderer = \"kustomize\"");
        let manifest = Manifest::from_toml_str(&source, directory.path()).expect("manifest");
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_output_for("build", deployment_yaml("ghcr.io/example/demo:1"));
        let images = collect_app_images(&manifest, &plan_for(&["demo"]), runner.clone())
            .await
            .expect("images");
        assert_eq!(
            images,
            BTreeSet::from(["ghcr.io/example/demo:1".to_owned()])
        );
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].args[0], "build");
        assert_eq!(calls[0].args[1], overlay.display().to_string());
    }

    #[tokio::test]
    async fn kustomize_upgrade_is_skipped_without_baseline_render() {
        let directory = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(directory.path().join("demo/overlays/kind")).expect("overlay");
        fs::write(
            directory
                .path()
                .join("demo/overlays/kind/kustomization.yaml"),
            "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n",
        )
        .expect("kustomization");
        let source = manifest_source(
            "",
            "renderer = \"kustomize\"\nupgrade = { from_values = [\"values-upgrade-from.yaml\"] }",
        );
        let manifest = Manifest::from_toml_str(&source, directory.path()).expect("manifest");
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_output_for("build", deployment_yaml("ghcr.io/example/demo:1"));
        let images = collect_app_images(&manifest, &plan_for(&["demo"]), runner.clone())
            .await
            .expect("images");
        assert_eq!(
            images,
            BTreeSet::from(["ghcr.io/example/demo:1".to_owned()])
        );
        assert_eq!(runner.call_count(), 1);
    }

    #[test]
    fn serde_json_value_extraction_ignores_non_strings() {
        let value: Value = serde_json::json!({
            "spec": {
                "containers": [
                    {"image": "example.test/app:1"},
                    {"image": {"repository": "ignored"}},
                    {"image": null},
                    {"image": 42}
                ]
            }
        });
        let mut images = BTreeSet::new();
        extract_images(&value, &mut images);
        assert_eq!(images, BTreeSet::from(["example.test/app:1".to_owned()]));
    }
}
