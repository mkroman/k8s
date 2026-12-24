//! Unit tests for catalogue conversion.

use std::fs;
use std::path::{Path, PathBuf};

use super::super::CatalogError;
use super::super::config::CatalogUpgradeDefaults;
use super::super::model::CatalogUpgrade;
use super::super::test_support;
use super::upgrade;
use crate::manifest::{Manifest, RendererKind, UpgradeSecurityProfile};

const FIXTURE_APPS: &str = r#"
projects:
  - name: agentgateway
    destinations:
      - namespace: agentgateway-system
  - name: cert-manager
    destinations:
      - namespace: cert-manager
  - name: monitoring
    destinations:
      - namespace: grafana
      - namespace: monitoring
    namespaceResourceBlacklist: []
  - name: mosquitto
    destinations:
      - namespace: mosquitto
    namespaceResourceWhitelist:
      - group: ""
        kind: ConfigMap
  - name: cloudnative-pg
    destinations:
      - namespace: cnpg-system
    clusterResourceWhitelist:
      - group: ""
        kind: Namespace
  - name: sealed-secrets
    destinations:
      - namespace: kube-system
  - name: spegel
    destinations:
      - namespace: spegel
  - name: vector
    destinations:
      - namespace: vector
namespaces:
  - name: spegel
    labels:
      pod-security.kubernetes.io/enforce: privileged
applications:
  - name: mosquitto
    project: mosquitto
    source:
      path: mosquitto
  - name: cert-manager
    project: cert-manager
    source:
      path: cert-manager
  - name: vector-agent
    project: vector
    source:
      path: vector
      helm:
        valueFiles:
          - values-agent.yaml
  - name: gateway-api
    annotations:
      argocd.argoproj.io/sync-wave: "-1"
    project: agentgateway
    source:
      path: gateway-api
    syncPolicy:
      automated:
        prune: true
        selfHeal: true
      syncOptions:
        - ApplyOutOfSyncOnly=true
        - ServerSideApply=true
  - name: monitoring
    project: monitoring
    source:
      path: monitoring
  - name: cloudnative-pg
    project: cloudnative-pg
    source:
      path: cert-manager
  - name: sealed-secrets
    project: sealed-secrets
    source:
      path: cert-manager
  - name: spegel
    project: spegel
    source:
      path: alpha
"#;

fn write_fixture(directory: &Path) {
    // A Helm chart with a kind values file.
    test_support::write_chart(directory, "cert-manager");
    fs::write(directory.join("cert-manager/values-kind.yaml"), "e2e: {}\n").expect("kind values");
    test_support::write_chart(directory, "vector");
    fs::write(directory.join("vector/values-kind.yaml"), "e2e: {}\n").expect("kind values");
    test_support::write_chart(directory, "gateway-api");
    test_support::write_chart(directory, "alpha");

    // Kustomize sources with kind overlays.
    for app in ["mosquitto", "monitoring"] {
        let overlay = directory.join(app).join("overlays/kind");
        fs::create_dir_all(&overlay).expect("overlay dir");
        fs::write(overlay.join("kustomization.yaml"), "resources: []\n").expect("kustomization");
    }

    test_support::write_apps_catalog(directory, FIXTURE_APPS);
    test_support::write_e2e_file(directory, "mosquitto", "applications:\n  mosquitto: {}\n");
    test_support::write_e2e_file(
        directory,
        "cert-manager",
        "applications:\n  cert-manager: {}\n  cloudnative-pg: {}\n  sealed-secrets: {}\n",
    );
    test_support::write_e2e_file(directory, "vector", "applications:\n  vector-agent: {}\n");
    test_support::write_e2e_file(
        directory,
        "gateway-api",
        "applications:\n  gateway-api: {}\n",
    );
    test_support::write_e2e_file(directory, "monitoring", "applications:\n  monitoring: {}\n");
    test_support::write_e2e_file(directory, "alpha", "applications:\n  spegel: {}\n");
}

#[test]
fn converts_sources_renderers_and_values() {
    let directory = tempfile::tempdir().expect("tempdir");
    write_fixture(directory.path());
    let manifest = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect("fixture manifest");

    let mosquitto = manifest.app("mosquitto").expect("mosquitto");
    assert_eq!(mosquitto.namespace.as_str(), "mosquitto");
    assert_eq!(
        mosquitto.project.as_ref().expect("project").as_str(),
        "mosquitto"
    );
    assert_eq!(mosquitto.source, PathBuf::from("mosquitto/overlays/kind"));
    assert_eq!(mosquitto.watch, vec![PathBuf::from("mosquitto")]);
    assert_eq!(mosquitto.renderer, RendererKind::Kustomize);
    assert_eq!(mosquitto.values, Vec::<PathBuf>::new());

    let cert_manager = manifest.app("cert-manager").expect("cert-manager");
    assert_eq!(cert_manager.namespace.as_str(), "cert-manager");
    assert_eq!(cert_manager.source, PathBuf::from("cert-manager"));
    assert_eq!(cert_manager.renderer, RendererKind::Helm);
    assert_eq!(cert_manager.values, vec![PathBuf::from("values-kind.yaml")]);

    let vector_agent = manifest.app("vector-agent").expect("vector-agent");
    assert_eq!(
        vector_agent.values,
        vec![
            PathBuf::from("values-agent.yaml"),
            PathBuf::from("values-kind.yaml")
        ]
    );
    assert_eq!(vector_agent.sync_policy.retry_limit, 20);

    let gateway = manifest.app("gateway-api").expect("gateway-api");
    assert_eq!(
        gateway.annotations.get("argocd.argoproj.io/sync-wave"),
        Some(&"-1".to_owned())
    );
    assert_eq!(
        gateway.sync_policy.sync_options,
        vec!["ApplyOutOfSyncOnly=true", "ServerSideApply=true"]
    );

    let monitoring = manifest.app("monitoring").expect("monitoring");
    assert_eq!(monitoring.source, PathBuf::from("monitoring/overlays/kind"));
    assert_eq!(monitoring.renderer, RendererKind::Kustomize);
    assert_eq!(monitoring.watch, vec![PathBuf::from("monitoring")]);
}

#[test]
fn converts_project_defaults_and_lists() {
    let directory = tempfile::tempdir().expect("tempdir");
    write_fixture(directory.path());
    let manifest = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect("fixture manifest");

    let agentgateway = manifest.project("agentgateway").expect("agentgateway");
    assert_eq!(agentgateway.source_repositories, Vec::<String>::new());
    assert_eq!(
        test_support::kinds(
            agentgateway
                .namespace_resource_blacklist
                .as_deref()
                .expect("default blacklist")
        ),
        vec![
            ("", "ResourceQuota"),
            ("", "LimitRange"),
            ("networking.k8s.io", "NetworkPolicy")
        ]
    );
    assert!(agentgateway.namespace_resource_whitelist.is_none());

    let monitoring = manifest.project("monitoring").expect("monitoring");
    assert_eq!(
        test_support::kinds(
            monitoring
                .namespace_resource_blacklist
                .as_deref()
                .expect("explicit opt-out")
        ),
        Vec::<(&str, &str)>::new()
    );

    let mosquitto = manifest.project("mosquitto").expect("mosquitto");
    assert!(mosquitto.namespace_resource_whitelist.is_some());
    assert!(mosquitto.namespace_resource_blacklist.is_none());

    let cloudnative_pg = manifest.project("cloudnative-pg").expect("cloudnative-pg");
    assert!(
        test_support::kinds(&cloudnative_pg.cluster_resource_whitelist)
            .contains(&("", "Namespace"))
    );

    let spegel_namespace = manifest.namespace("spegel").expect("spegel namespace");
    assert_eq!(
        spegel_namespace
            .labels
            .get("pod-security.kubernetes.io/enforce")
            .map(String::as_str),
        Some("privileged")
    );
    assert!(manifest.namespace("kube-system").is_some());
    assert!(manifest.namespace("cnpg-system").is_some());
}

#[test]
fn upgrade_defaults_fill_missing_app_values() {
    let upgrade = CatalogUpgrade {
        enabled: true,
        from_values: Vec::new(),
        container: Some("app".to_owned()),
        data_path: Some("/data".to_owned()),
        timeout_seconds: None,
        security_profile: None,
        verify_pvc_retention: None,
    };
    let defaults = CatalogUpgradeDefaults {
        timeout_seconds: Some(42),
        security_profile: Some("none".to_owned()),
        verify_pvc_retention: Some(false),
    };

    let spec = upgrade::upgrade_spec("demo", &upgrade, &defaults).expect("upgrade spec");
    assert_eq!(spec.timeout_seconds, 42);
    assert_eq!(spec.security_profile, UpgradeSecurityProfile::None);
    assert!(!spec.verify_pvc_retention);
}

#[test]
fn unknown_upgrade_security_profile_is_rejected() {
    let upgrade = CatalogUpgrade {
        enabled: true,
        from_values: Vec::new(),
        container: None,
        data_path: None,
        timeout_seconds: None,
        security_profile: Some("permissive".to_owned()),
        verify_pvc_retention: None,
    };
    let error = upgrade::upgrade_spec("demo", &upgrade, &CatalogUpgradeDefaults::default())
        .expect_err("unknown profile");
    assert!(
        matches!(error, CatalogError::InvalidUpgradeProfile { ref app, ref value }
            if app == "demo" && value == "permissive"),
        "{error:?}"
    );
}
