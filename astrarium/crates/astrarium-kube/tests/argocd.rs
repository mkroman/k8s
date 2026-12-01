//! Argo CD resource building and installation against the in-memory API.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::time::Duration;

use kube::core::DynamicObject;
use serde_json::{Value, json};

use astrarium_kube::argocd::{
    DEFAULT_DESTINATION_SERVER, InstallError, PublishedChart, app_project,
    application_for_manifest, apply_app_project, apply_application, apply_namespace,
    install_argo_cd,
};
use astrarium_kube::kube::{APP_PROJECT, APPLICATION, ApplyOptions, NAMESPACE};
use astrarium_suite::manifest::Manifest;
use astrarium_suite::types::ChartVersion;
use astrarium_test_support::{FakeClock, FakeCommandRunner, FakeKubeApi};
use astrarium_toolchain::command::Tool;

fn version(value: &str) -> ChartVersion {
    value.parse().expect("chart version")
}

const MANIFEST: &str = r#"
[project]
name = "suite"
root = "."

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []

[[projects]]
name = "demo"
description = "Demo project"
source_repositories = ["*"]
destinations = [{ namespace = "demo" }]
namespace_resource_whitelist = []

[[namespaces]]
name = "demo"
labels = { "pod-security.kubernetes.io/enforce" = "restricted" }
annotations = { "example.test/owner" = "suite" }

[[apps]]
name = "demo"
namespace = "demo"
source = "demo"
inline_values = { replicaCount = 1 }
annotations = { "example.test/owner" = "suite" }
"#;

fn fixture() -> Manifest {
    Manifest::from_toml_str(MANIFEST, Path::new(".")).expect("manifest")
}

fn chart() -> PublishedChart {
    PublishedChart::new(
        "http://127.0.0.1:1234",
        "demo",
        version("0.1.0"),
        json!({
            "replicaCount": 1,
            "enabled": true,
            "image": {"tag": "v1.2.3"},
        }),
    )
}

const INSTALL_OUTPUT: &str = r"
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata:
  name: applications.argoproj.io
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: argocd-redis
  namespace: argocd
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: argocd-repo-server
  namespace: argocd
---
apiVersion: apps/v1
kind: StatefulSet
metadata:
  name: argocd-application-controller
  namespace: argocd
";

fn install_manifest() -> (tempfile::TempDir, Manifest) {
    let directory = tempfile::tempdir().expect("temp project");
    let manifest = Manifest::from_toml_str(
        r#"
[project]
name = "install-test"
root = "."

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []

[argocd]
install = "argocd"
wait_timeout = "10s"
"#,
        directory.path(),
    )
    .expect("manifest");
    (directory, manifest)
}

fn dynamic_object(value: Value) -> DynamicObject {
    serde_json::from_value(value).expect("dynamic object")
}

fn established_crd(name: &str) -> DynamicObject {
    dynamic_object(serde_json::json!({
        "apiVersion": "apiextensions.k8s.io/v1",
        "kind": "CustomResourceDefinition",
        "metadata": {"name": name},
        "status": {"conditions": [{"type": "Established", "status": "True"}]},
    }))
}

fn ready_deployment(name: &str) -> DynamicObject {
    dynamic_object(serde_json::json!({
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "metadata": {"name": name, "namespace": "argocd"},
        "status": {"availableReplicas": 1},
    }))
}

fn ready_stateful_set(name: &str) -> DynamicObject {
    dynamic_object(serde_json::json!({
        "apiVersion": "apps/v1",
        "kind": "StatefulSet",
        "metadata": {"name": name, "namespace": "argocd"},
        "status": {"readyReplicas": 1},
    }))
}

fn object_kind(object: &DynamicObject) -> Option<&str> {
    object.types.as_ref().map(|types| types.kind.as_str())
}

fn assert_timeout(error: InstallError, what: &str, timeout: Duration) {
    match error {
        InstallError::Timeout {
            what: actual,
            timeout: actual_timeout,
        } => {
            assert_eq!(actual, what);
            assert_eq!(actual_timeout, timeout);
        }
        other => panic!("expected a timeout, got {other:?}"),
    }
}

#[tokio::test]
async fn applies_typed_resources_through_the_kube_api() {
    let manifest = fixture();
    let app = manifest.app("demo").expect("app");
    let resource = application_for_manifest(
        &manifest,
        app,
        &chart(),
        "argocd",
        DEFAULT_DESTINATION_SERVER,
    )
    .expect("application");
    let api = FakeKubeApi::new();
    let options = ApplyOptions::dry_run();
    apply_application(&api, &resource, options.clone())
        .await
        .expect("applied");

    let applied = api.applied();
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].key.resource, APPLICATION);
    assert_eq!(applied[0].key.namespace.as_deref(), Some("argocd"));
    assert_eq!(applied[0].key.name, "demo");
    assert!(applied[0].options.dry_run);
    assert!(applied[0].options.strict);
    assert_eq!(
        applied[0]
            .object
            .types
            .as_ref()
            .map(|types| (types.api_version.as_str(), types.kind.as_str())),
        Some(("argoproj.io/v1alpha1", "Application"))
    );

    let namespace_spec = manifest.namespace("demo").expect("namespace");
    apply_namespace(&api, namespace_spec, options.clone())
        .await
        .expect("applied namespace");
    let project = manifest.project("demo").expect("project");
    let project_resource = app_project(
        project,
        "argocd",
        "http://127.0.0.1:1234",
        DEFAULT_DESTINATION_SERVER,
    );
    apply_app_project(&api, &project_resource, options)
        .await
        .expect("applied project");

    let applied = api.applied();
    assert_eq!(applied.len(), 3);
    assert_eq!(applied[1].key.resource, NAMESPACE);
    assert_eq!(applied[1].key.namespace, None);
    assert_eq!(applied[2].key.resource, APP_PROJECT);
    assert_eq!(applied[2].key.name, "demo");
}

#[tokio::test]
async fn install_applies_crds_first_and_waits_on_the_injected_clock() {
    let (_directory, manifest) = install_manifest();
    let runner = FakeCommandRunner::new();
    runner.push_output_for("build", INSTALL_OUTPUT);
    let kube = FakeKubeApi::new()
        .with_object_data(established_crd("applications.argoproj.io"))
        .with_object_data(ready_deployment("argocd-redis"))
        .with_object_data(ready_deployment("argocd-repo-server"))
        .with_object_data(ready_stateful_set("argocd-application-controller"));
    let clock = FakeClock::default();

    install_argo_cd(&runner, &kube, &manifest, &clock)
        .await
        .expect("install");

    assert_eq!(clock.sleep_count(), 0);

    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.tool(), Some(Tool::Kustomize));
    assert_eq!(call.args.first().map(String::as_str), Some("build"));
    let install_path = manifest
        .resolve_path(&manifest.argocd.install)
        .expect("path");
    assert_eq!(
        call.args.get(1).map(String::as_str),
        Some(install_path.to_str().expect("utf-8 path"))
    );
    assert_eq!(call.cwd.as_deref(), Some(manifest.project.root.as_path()));

    let applied = kube.dynamic_applied();
    assert_eq!(applied.len(), 5);

    let namespace = applied.first().expect("namespace apply");
    assert_eq!(object_kind(&namespace.object), Some("Namespace"));
    assert_eq!(namespace.object.metadata.name.as_deref(), Some("argocd"));
    assert_eq!(namespace.options.field_manager, "astrarium");
    assert!(namespace.options.strict);

    let documents = &applied[1..];
    assert_eq!(
        object_kind(&documents.first().expect("crd apply").object),
        Some("CustomResourceDefinition")
    );
    let mut seen_non_crd = false;
    for call in documents {
        if object_kind(&call.object) == Some("CustomResourceDefinition") {
            assert!(!seen_non_crd, "CRDs must be applied before other objects");
        } else {
            seen_non_crd = true;
        }
    }

    let applied_names: Vec<(&str, Option<&str>)> = documents
        .iter()
        .map(|call| {
            (
                object_kind(&call.object).unwrap_or("<unknown>"),
                call.object.metadata.name.as_deref(),
            )
        })
        .collect();
    assert!(applied_names.contains(&("Deployment", Some("argocd-redis"))));
    assert!(applied_names.contains(&("Deployment", Some("argocd-repo-server"))));
    assert!(applied_names.contains(&("StatefulSet", Some("argocd-application-controller"))));
}

#[tokio::test]
async fn install_times_out_waiting_for_crds_on_the_injected_clock() {
    let timeout = Duration::from_secs(10);
    let (_directory, manifest) = install_manifest();
    let runner = FakeCommandRunner::new();
    runner.push_output_for("build", INSTALL_OUTPUT);
    let clock = FakeClock::default();
    let kube = FakeKubeApi::new().with_object_data(dynamic_object(json!({
        "apiVersion": "apiextensions.k8s.io/v1",
        "kind": "CustomResourceDefinition",
        "metadata": {"name": "applications.argoproj.io"},
        "status": {"conditions": [{"type": "Established", "status": "False"}]},
    })));

    let error = install_argo_cd(&runner, &kube, &manifest, &clock)
        .await
        .expect_err("crd timeout");

    assert_timeout(
        error,
        "CustomResourceDefinition applications.argoproj.io",
        timeout,
    );
    assert_eq!(clock.sleep_count(), 40);
    assert_eq!(clock.total_slept(), Duration::from_secs(10));
    assert_eq!(kube.object_gets(), 41);
}

#[tokio::test]
async fn install_times_out_waiting_for_workloads_on_the_injected_clock() {
    let timeout = Duration::from_secs(10);
    let (_directory, manifest) = install_manifest();
    let runner = FakeCommandRunner::new();
    runner.push_output_for("build", INSTALL_OUTPUT);
    let clock = FakeClock::default();
    let kube = FakeKubeApi::new()
        .with_object_data(established_crd("applications.argoproj.io"))
        .with_object_data(dynamic_object(json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {"name": "argocd-redis", "namespace": "argocd"},
            "status": {"availableReplicas": 0},
        })));

    let error = install_argo_cd(&runner, &kube, &manifest, &clock)
        .await
        .expect_err("workload timeout");

    assert_timeout(error, "Deployment/argocd-redis", timeout);
    assert_eq!(clock.sleep_count(), 20);
    assert_eq!(clock.total_slept(), Duration::from_secs(10));
}
