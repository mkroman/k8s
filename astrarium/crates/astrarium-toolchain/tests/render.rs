//! Helm, Kustomize and chart repository rendering with a scripted runner.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use astrarium_suite::manifest::RendererKind;
use astrarium_suite::types::{AppName, ChartVersion, NamespaceName};
use astrarium_test_support::{FakeCommandRunner, transient_error};
use astrarium_toolchain::render::{
    ChartRenderer, HelmRenderer, HttpChartRepository, KustomizeRenderer, RenderError,
    RenderRequest, RenderToolchain, RenderValues, RetryPolicy, WRAPPER_CHART_TEMPLATE,
    write_wrapper_chart,
};

const MANIFESTS: &str = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: one\n---\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: two\n";

fn request(app: &str, source: &Path, output: &Path) -> RenderRequest {
    RenderRequest {
        app: AppName::new(app).expect("app name"),
        source: source.to_path_buf(),
        renderer: RendererKind::Helm,
        values: RenderValues {
            common_values: None,
            values_files: Vec::new(),
            inline_values: serde_json::Value::Object(serde_json::Map::new()),
        },
        output_dir: output.to_path_buf(),
        chart_version: None,
        release_name: app.to_owned(),
        namespace: NamespaceName::new("default").expect("namespace"),
        dry_run: true,
        toolchain: RenderToolchain {
            helm_program: "helm".to_owned(),
            kustomize_program: "kustomize".to_owned(),
            kustomize_args: Vec::new(),
            repositories: Vec::new(),
            timeout: Duration::from_secs(30),
        },
    }
}

fn version(value: &str) -> ChartVersion {
    value.parse().expect("chart version")
}

fn chart(directory: &Path, extra: &str) {
    std::fs::create_dir_all(directory.join("templates")).expect("templates");
    std::fs::write(
        directory.join("Chart.yaml"),
        format!("apiVersion: v2\nname: demo\nversion: 0.1.0\n{extra}"),
    )
    .expect("Chart.yaml");
    std::fs::write(
        directory.join("templates/configmap.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: demo\n",
    )
    .expect("template");
}

#[tokio::test]
async fn dependency_build_is_retried_then_packaged() {
    let directory = tempfile::tempdir().expect("tempdir");
    let source = directory.path().join("chart");
    chart(&source, "");
    let output = directory.path().join("out");

    let runner = Arc::new(FakeCommandRunner::new());
    runner.push_error_for("dependency", transient_error());
    runner.push_error_for("dependency", transient_error());
    let renderer = HelmRenderer::new(runner.clone()).with_retry_policy(RetryPolicy::new(
        5,
        Duration::ZERO,
        Duration::ZERO,
    ));
    let mut render_request = request("demo", &source, &output);
    render_request.dry_run = false;

    let chart_output = renderer
        .render(render_request)
        .await
        .expect("rendered chart");
    assert_eq!(runner.count_calls_containing("dependency"), 3);
    assert_eq!(chart_output.chart_name, "demo");
    assert_eq!(chart_output.chart_version.to_string(), "0.1.0");
    assert_eq!(
        chart_output
            .chart_path
            .file_name()
            .and_then(std::ffi::OsStr::to_str),
        Some("demo-0.1.0.tgz")
    );
    let package = runner
        .calls()
        .into_iter()
        .find(|call| call.args.first().is_some_and(|arg| arg == "package"))
        .expect("package call");
    assert!(package.args.iter().any(|argument| argument == "0.1.0"));
}

#[tokio::test]
async fn registers_dependency_repositories() {
    let directory = tempfile::tempdir().expect("tempdir");
    let source = directory.path().join("chart");
    chart(
        &source,
        "dependencies:\n  - name: dep\n    version: 1.0.0\n    repository: https://charts.example.test\n",
    );
    let output = directory.path().join("out");
    let runner = Arc::new(FakeCommandRunner::new());
    let renderer = HelmRenderer::new(runner.clone());
    let mut render_request = request("demo", &source, &output);
    render_request.dry_run = false;
    renderer.render(render_request).await.expect("rendered");

    let repository = runner
        .calls()
        .into_iter()
        .find(|call| call.args.first().is_some_and(|arg| arg == "repo"))
        .expect("repo add call");
    assert!(
        repository
            .args
            .iter()
            .any(|argument| argument.contains("--force-update"))
    );
    assert!(
        repository
            .args
            .iter()
            .any(|argument| argument == "https://charts.example.test")
    );
}

#[tokio::test]
async fn template_output_sets_the_manifest_count() {
    let directory = tempfile::tempdir().expect("tempdir");
    let source = directory.path().join("chart");
    chart(&source, "");
    let output = directory.path().join("out");
    let runner = Arc::new(FakeCommandRunner::new());
    runner.push_output_for(
        "template",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: one\n---\napiVersion: v1\nkind: Service\nmetadata:\n  name: two\n",
    );
    let renderer = HelmRenderer::new(runner);
    let mut render_request = request("demo", &source, &output);
    render_request.values.inline_values = serde_json::json!({"enabled": true, "replicas": 2});
    let chart_output = renderer.render(render_request).await.expect("rendered");
    assert_eq!(chart_output.manifest_count, Some(2));
    assert_eq!(chart_output.values["enabled"], true);
    assert_eq!(chart_output.values["replicas"], 2);
}

#[tokio::test]
async fn rejects_non_mapping_values() {
    let directory = tempfile::tempdir().expect("tempdir");
    let source = directory.path().join("chart");
    chart(&source, "");
    let values = directory.path().join("values.yaml");
    std::fs::write(&values, "- not\n- a mapping\n").expect("values");
    let output = directory.path().join("out");
    let runner = Arc::new(FakeCommandRunner::new());
    let renderer = HelmRenderer::new(runner);
    let mut render_request = request("demo", &source, &output);
    render_request.dry_run = false;
    render_request.values.values_files = vec![values];
    let error = renderer.render(render_request).await.unwrap_err();
    assert!(matches!(error, RenderError::Values { .. }), "{error}");
}

#[test]
fn wrapper_chart_contains_raw_manifests() {
    let directory = tempfile::tempdir().expect("tempdir");
    let app = AppName::new("demo").expect("app");
    let version = version("0.3.0");
    let wrapper = write_wrapper_chart(&directory.path().join("wrapper"), &app, &version, MANIFESTS)
        .expect("wrapper");

    assert_eq!(wrapper.name, "astrarium-demo");
    assert_eq!(wrapper.version.to_string(), "0.3.0");
    assert_eq!(wrapper.manifest_count, 2);
    assert_eq!(
        std::fs::read_to_string(wrapper.directory.join("Chart.yaml")).expect("Chart.yaml"),
        "apiVersion: v2\nname: astrarium-demo\ndescription: Rendered Kustomize manifests for demo\ntype: application\nversion: 0.3.0\n"
    );
    assert_eq!(
        std::fs::read_to_string(wrapper.directory.join("manifests.yaml")).expect("manifests"),
        MANIFESTS
    );
    assert_eq!(
        std::fs::read_to_string(wrapper.directory.join("templates/manifests.yaml"))
            .expect("template"),
        "{{ .Files.Get \"manifests.yaml\" }}"
    );
    assert_eq!(
        WRAPPER_CHART_TEMPLATE,
        "{{ .Files.Get \"manifests.yaml\" }}"
    );
}

#[tokio::test]
async fn renders_and_packages_a_wrapper() {
    let directory = tempfile::tempdir().expect("tempdir");
    let source = directory.path().join("overlay");
    std::fs::create_dir_all(&source).expect("overlay");
    let output = directory.path().join("out");
    let runner = Arc::new(FakeCommandRunner::new());
    runner.push_output_for("build", MANIFESTS);
    let renderer = KustomizeRenderer::new(runner.clone());

    let mut render_request = request("demo", &source, &output);
    render_request.renderer = RendererKind::Kustomize;
    render_request.toolchain.kustomize_args =
        vec!["--load-restrictor".to_owned(), "none".to_owned()];
    let chart_output = renderer.render(render_request).await.expect("rendered");

    assert_eq!(chart_output.chart_name, "astrarium-demo");
    assert_eq!(chart_output.chart_version.to_string(), "0.0.0");
    assert_eq!(chart_output.manifest_count, Some(2));
    assert!(
        chart_output
            .values
            .as_object()
            .is_some_and(serde_json::Map::is_empty)
    );
    assert_eq!(
        chart_output
            .chart_path
            .file_name()
            .and_then(std::ffi::OsStr::to_str),
        Some("astrarium-demo-0.0.0.tgz")
    );

    let calls = runner.calls();
    let build = calls
        .iter()
        .find(|call| call.args.first().is_some_and(|arg| arg == "build"))
        .expect("build call");
    assert!(
        build
            .args
            .iter()
            .any(|argument| argument == "--load-restrictor")
    );
    let package = calls
        .iter()
        .find(|call| call.args.first().is_some_and(|arg| arg == "package"))
        .expect("package call");
    assert!(package.args.iter().any(|argument| argument == "0.0.0"));
}

#[tokio::test]
async fn indexes_the_directory_with_the_bound_url() {
    let directory = tempfile::tempdir().expect("tempdir");
    let runner = Arc::new(FakeCommandRunner::new());
    let server = HttpChartRepository::new(runner.clone())
        .with_host("127.0.0.1")
        .serve_with_index(directory.path())
        .await
        .expect("server");
    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].args,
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
