//! Unit tests for catalogue conversion.

use std::path::PathBuf;

use super::super::CatalogError;
use super::super::model::{CatalogUpgrade, CatalogUpgradeDefaults};
use super::super::test_support;
use super::upgrade;
use crate::manifest::{Manifest, RendererKind, UpgradeSecurityProfile};

#[test]
fn converts_sources_renderers_and_values() {
    let manifest = Manifest::load(test_support::repository_root().join("astrarium.toml"))
        .expect("repository manifest");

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
    let manifest = Manifest::load(test_support::repository_root().join("astrarium.toml"))
        .expect("repository manifest");

    let agentgateway = manifest.project("agentgateway").expect("agentgateway");
    assert_eq!(
        agentgateway.source_repositories,
        vec!["https://github.com/mkroman/k8s"]
    );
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
