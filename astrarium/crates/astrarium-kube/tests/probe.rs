//! Probe checks against the in-memory Kubernetes API.

use std::collections::BTreeMap;

use std::path::PathBuf;

use astrarium_kube::kube::{ObjectReference, ProxyRequest};
use astrarium_kube::probe;
use astrarium_kube::probe::ProbeError;
use astrarium_suite::manifest::{
    AppSpec, HelmOptions, KustomizeOptions, PrometheusTargets, RendererKind, ResourceRef,
    SyncPolicySpec,
};
use astrarium_suite::{AppName, NamespaceName};
use astrarium_test_support::FakeKubeApi;

fn resource(namespace: Option<&str>) -> ResourceRef {
    ResourceRef {
        api_version: "apps/v1".to_owned(),
        kind: "Deployment".to_owned(),
        namespace: namespace.map(|name| NamespaceName::new(name).expect("namespace")),
        name: "demo".to_owned(),
    }
}

fn object_reference(resource: &ResourceRef) -> ObjectReference {
    resource.namespace.as_ref().map_or_else(
        || {
            ObjectReference::cluster(
                resource.api_version.clone(),
                resource.kind.clone(),
                resource.name.clone(),
            )
        },
        |namespace| {
            ObjectReference::namespaced(
                resource.api_version.clone(),
                resource.kind.clone(),
                namespace.as_str(),
                resource.name.clone(),
            )
        },
    )
}

#[tokio::test]
async fn resources_must_exist() {
    let existing = object_reference(&resource(Some("demo")));
    let api = FakeKubeApi::new().with_object(existing);
    let checked = [resource(Some("demo"))];
    probe::check_resources(&api, &checked)
        .await
        .expect("resource exists");

    let api = FakeKubeApi::new();
    let error = probe::check_resources(&api, &checked[..])
        .await
        .expect_err("missing resource rejected");
    assert!(matches!(
        error,
        ProbeError::MissingResource {
            namespace,
            ..
        } if namespace == "demo"
    ));
}

#[tokio::test]
async fn prometheus_is_queried_through_the_service_proxy() {
    let api = FakeKubeApi::new().with_proxy_response(
        r#"{
            "status": "success",
            "data": {
                "activeTargets": [
                    {"labels": {"job": "kubelet"}, "health": "up"},
                    {"labels": {"job": "apiserver"}, "health": "up"}
                ]
            }
        }"#,
    );
    let targets = PrometheusTargets {
        namespace: NamespaceName::new("monitoring").expect("namespace"),
        service: "prometheus".to_owned(),
        port: 9090,
        jobs: vec!["kubelet".to_owned(), "apiserver".to_owned()],
    };
    probe::check_prometheus(&api, &targets)
        .await
        .expect("targets up");
    assert_eq!(
        api.proxy_requests(),
        vec![ProxyRequest::new(
            "monitoring",
            "prometheus",
            9090,
            "/api/v1/targets?state=active"
        )]
    );
}

#[test]
fn missing_or_down_targets_fail() {
    let payload = r#"{
        "status": "success",
        "data": {
            "activeTargets": [
                {"labels": {"job": "kubelet"}, "health": "up"},
                {"labels": {"job": "apiserver"}, "health": "down"}
            ]
        }
    }"#;
    let error = probe::check_targets_payload(
        payload,
        &[
            "kubelet".to_owned(),
            "apiserver".to_owned(),
            "kube-dns".to_owned(),
        ],
    )
    .expect_err("missing or down targets rejected");
    match error {
        ProbeError::TargetsDown(summary) => {
            assert!(summary.contains("apiserver=down"));
            assert!(summary.contains("kube-dns=missing"));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    probe::check_targets_payload(payload, &["kubelet".to_owned()]).expect("kubelet up");
}

#[test]
fn invalid_responses_fail() {
    let error = probe::check_targets_payload("not json", &["kubelet".to_owned()])
        .expect_err("invalid JSON rejected");
    assert!(matches!(error, ProbeError::InvalidTargets { .. }));
    let error = probe::check_targets_payload(
        r#"{"status": "error", "error": "bad"}"#,
        &["kubelet".to_owned()],
    )
    .expect_err("error status rejected");
    assert!(matches!(error, ProbeError::InvalidTargets { .. }));
}

#[tokio::test]
async fn check_app_reports_counts() {
    let api = FakeKubeApi::new()
        .with_object(object_reference(&resource(Some("demo"))))
        .with_proxy_response(
            r#"{"status":"success","data":{"activeTargets":[{"labels":{"job":"demo"},"health":"up"}]}}"#,
        );
    let app = AppSpec {
        name: AppName::new("demo").expect("app"),
        namespace: NamespaceName::new("demo").expect("namespace"),
        project: None,
        source: PathBuf::from("demo"),
        renderer: RendererKind::Helm,
        values: Vec::new(),
        common_values: None,
        inline_values: BTreeMap::new(),
        requires: Vec::new(),
        watch: Vec::new(),
        upgrade: None,
        requires_fresh_image: false,
        requires_containerd_config: false,
        stale_probe_resources: None,
        resources: vec![ResourceRef {
            api_version: "apps/v1".to_owned(),
            kind: "Deployment".to_owned(),
            namespace: Some(NamespaceName::new("demo").expect("namespace")),
            name: "demo".to_owned(),
        }],
        prometheus_targets: Some(PrometheusTargets {
            namespace: NamespaceName::new("monitoring").expect("namespace"),
            service: "prometheus".to_owned(),
            port: 9090,
            jobs: vec!["demo".to_owned()],
        }),
        timeout_seconds: None,
        sync_policy: SyncPolicySpec::default(),
        annotations: BTreeMap::new(),
        helm: HelmOptions::default(),
        kustomize: KustomizeOptions::default(),
    };
    let outcome = probe::check_app(&api, &app).await.expect("probe passes");
    assert_eq!(outcome.resources_checked, 1);
    assert_eq!(outcome.jobs_checked, 1);
}
