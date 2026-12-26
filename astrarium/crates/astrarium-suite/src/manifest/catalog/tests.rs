//! Unit tests for the YAML catalogue adapter.

use std::path::PathBuf;

use super::CatalogError;
use super::load;
use super::test_support;
use crate::manifest::{Manifest, ManifestError, RendererKind, UpgradeSecurityProfile};
use crate::{AppName, NamespaceName};

const LOCAL_E2E_APPS: &str = r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
  - name: beta
    destinations:
      - namespace: beta
namespaces:
  - name: alpha
  - name: beta
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
  - name: beta
    project: beta
    source:
      path: alpha
";

const LOCAL_E2E_METADATA: &str = r"
applications:
  alpha:
    probe: true
    requires:
      - beta
    resources:
      - apiVersion: v1
        kind: ConfigMap
        namespace: alpha
        name: demo
    prometheus_targets:
      namespace: alpha
      service: metrics
      port: 9090
      jobs:
        - job-a
    timeout_seconds: 900
    requires_fresh_image: true
    requires_containerd_config: true
    stale_probe_resources:
      namespace: alpha
      resource_names:
        - daemonset/cleanup
      pod_label_selectors:
        - app=demo
    retry_limit: 3
    upgrade:
      enabled: true
      from_values:
        - values-upgrade-from.yaml
      container: demo
      data_path: /var/lib/demo
    extra_manifests:
      - argo-cd/overlays/production/manifests/repository.cr-agentgateway-dev.yaml
  beta: {}
";

#[test]
fn converts_chart_local_e2e_metadata() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_apps_catalog(directory.path(), LOCAL_E2E_APPS);
    test_support::write_e2e_file(directory.path(), "alpha", LOCAL_E2E_METADATA);

    let file: super::E2eFile =
        load::read_yaml(&directory.path().join("alpha/tests/e2e.yaml")).expect("e2e file");
    let alpha_meta = &file.applications["alpha"];
    assert!(alpha_meta.probe);
    assert_eq!(
        alpha_meta.extra_manifests,
        vec![PathBuf::from(
            "argo-cd/overlays/production/manifests/repository.cr-agentgateway-dev.yaml"
        )]
    );

    let manifest = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect("catalog manifest");
    let alpha = manifest.app("alpha").expect("alpha");
    assert_eq!(
        alpha
            .requires
            .iter()
            .map(AppName::as_str)
            .collect::<Vec<_>>(),
        vec!["beta"]
    );
    assert!(alpha.requires_fresh_image);
    assert!(alpha.requires_containerd_config);
    assert_eq!(alpha.timeout_seconds, Some(900));
    assert_eq!(alpha.sync_policy.retry_limit, 3);
    assert_eq!(alpha.resources.len(), 1);
    assert_eq!(alpha.resources[0].kind, "ConfigMap");
    assert_eq!(
        alpha.resources[0]
            .namespace
            .as_ref()
            .map(NamespaceName::as_str),
        Some("alpha")
    );
    let targets = alpha.prometheus_targets.as_ref().expect("targets");
    assert_eq!(targets.service, "metrics");
    assert_eq!(targets.port, 9090);
    assert_eq!(targets.jobs, vec!["job-a"]);
    let stale = alpha
        .stale_probe_resources
        .as_ref()
        .expect("stale resources");
    assert_eq!(stale.resource_names, vec!["daemonset/cleanup"]);
    assert_eq!(stale.pod_label_selectors, vec!["app=demo"]);
    let upgrade = alpha.upgrade.as_ref().expect("upgrade");
    assert!(upgrade.enabled);
    assert_eq!(upgrade.container.as_deref(), Some("demo"));
    assert_eq!(upgrade.data_path.as_deref(), Some("/var/lib/demo"));
    assert_eq!(
        upgrade.from_values,
        vec![PathBuf::from("values-upgrade-from.yaml")]
    );
    assert_eq!(upgrade.timeout_seconds, 600);
    assert_eq!(upgrade.security_profile, UpgradeSecurityProfile::Restricted);
    assert!(upgrade.verify_pvc_retention);
    assert!(manifest.app("beta").is_some());
}

#[test]
fn legacy_e2e_catalogues_still_select_apps() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_catalogs(directory.path(), test_support::APPS, test_support::E2E);

    let manifest = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect("legacy catalog manifest");
    let alpha = manifest.app("alpha").expect("alpha");
    assert_eq!(alpha.namespace.as_str(), "alpha");
    assert_eq!(alpha.source, PathBuf::from("alpha"));
}

#[test]
fn empty_local_e2e_metadata_is_rejected() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_apps_catalog(directory.path(), test_support::APPS);

    let error = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect_err("empty e2e metadata");
    assert!(
        matches!(error, ManifestError::Catalog(CatalogError::EmptyE2e { .. })),
        "{error:?}"
    );
    assert!(error.to_string().contains("no e2e applications"), "{error}");
}

#[test]
fn empty_legacy_e2e_catalog_is_rejected() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_catalogs(directory.path(), test_support::APPS, "apps: {}\n");

    let error = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect_err("empty legacy e2e catalog");
    assert!(
        matches!(error, ManifestError::Catalog(CatalogError::EmptyE2e { .. })),
        "{error:?}"
    );
}

#[test]
fn rejects_conflicting_e2e_and_e2e_file_config() {
    let directory = tempfile::tempdir().expect("tempdir");
    let source = test_support::MANIFEST.replace(
        "e2e = \"e2e.yaml\"",
        "e2e = \"e2e.yaml\"\ne2e_file = \"tests/e2e.yaml\"",
    );
    let error =
        Manifest::from_toml_str(&source, directory.path()).expect_err("conflicting e2e sources");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::ConflictingE2eSource)
        ),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(message.contains("e2e"), "{message}");
    assert!(message.contains("e2e_file"), "{message}");
}

#[test]
fn rejects_missing_e2e_source_config() {
    let directory = tempfile::tempdir().expect("tempdir");
    let source = test_support::E2E_FILE_MANIFEST.replace("e2e_file = \"tests/e2e.yaml\"\n", "");
    let error = Manifest::from_toml_str(&source, directory.path()).expect_err("missing e2e source");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::MissingE2eSource)
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("e2e_file"), "{error}");
}

#[test]
fn rejects_escaping_e2e_file_paths() {
    let directory = tempfile::tempdir().expect("tempdir");
    for path in [
        "",
        "../outside.yaml",
        "/tmp/outside.yaml",
        "tests/../e2e.yaml",
    ] {
        let source = test_support::E2E_FILE_MANIFEST.replace(
            "e2e_file = \"tests/e2e.yaml\"",
            &format!("e2e_file = {path:?}"),
        );
        let error =
            Manifest::from_toml_str(&source, directory.path()).expect_err("unsafe e2e_file path");
        assert!(
            matches!(
                error,
                ManifestError::Catalog(CatalogError::InvalidE2eFilePath { .. })
            ),
            "{path:?}: {error:?}"
        );
    }
}

#[test]
fn missing_e2e_file_and_entry_opt_out() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_apps_catalog(
        directory.path(),
        r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
  - name: beta
    project: alpha
    source:
      path: alpha
  - name: gamma
    project: alpha
    source:
      path: gamma
",
    );
    test_support::write_e2e_file(directory.path(), "alpha", "applications:\n  alpha: {}\n");

    let manifest = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect("opt-out catalog");
    assert_eq!(
        manifest
            .apps
            .iter()
            .map(|app| app.name.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha"]
    );
}

#[test]
fn unknown_application_in_e2e_file_is_rejected() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_apps_catalog(directory.path(), test_support::APPS);
    test_support::write_e2e_file(
        directory.path(),
        "alpha",
        "applications:\n  alpha: {}\n  ghost: {}\n",
    );

    let error = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect_err("unknown e2e application");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::UnknownE2eApplication { ref app, ref path })
                if app == "ghost" && path.ends_with("alpha/tests/e2e.yaml")
        ),
        "{error:?}"
    );
}

#[test]
fn e2e_file_rejects_unknown_top_level_fields() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_apps_catalog(directory.path(), test_support::APPS);
    test_support::write_e2e_file(
        directory.path(),
        "alpha",
        "applications:\n  alpha: {}\nunknown: true\n",
    );

    let error = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect_err("unknown top-level e2e field");
    assert!(
        matches!(error, ManifestError::Catalog(CatalogError::Parse { .. })),
        "{error:?}"
    );
    assert!(error.to_string().contains("unknown field"), "{error}");
}

#[test]
fn dormant_application_e2e_file_is_ignored() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_apps_catalog(directory.path(), test_support::APPS);
    test_support::write_e2e_file(directory.path(), "alpha", "applications:\n  alpha: {}\n");
    test_support::write_e2e_file(
        directory.path(),
        "zigbee2mqtt",
        "applications:\n  ghost: {}\n",
    );

    let manifest = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect("dormant file ignored");
    assert!(manifest.app("alpha").is_some());
    assert!(manifest.app("zigbee2mqtt").is_none());
}

#[test]
fn shared_e2e_file_selects_multiple_applications() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "vector");
    test_support::write_apps_catalog(
        directory.path(),
        r"
projects:
  - name: vector
    destinations:
      - namespace: vector
namespaces:
  - name: vector
applications:
  - name: vector-agent
    project: vector
    source:
      path: vector
  - name: vector-aggregator
    project: vector
    source:
      path: vector
",
    );
    test_support::write_e2e_file(
        directory.path(),
        "vector",
        r"
applications:
  vector-agent:
    requires:
      - vector-aggregator
  vector-aggregator: {}
",
    );

    let manifest = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect("shared e2e file");
    let agent = manifest.app("vector-agent").expect("vector-agent");
    assert_eq!(
        agent
            .requires
            .iter()
            .map(AppName::as_str)
            .collect::<Vec<_>>(),
        vec!["vector-aggregator"]
    );
    assert!(manifest.app("vector-aggregator").is_some());
}

#[test]
fn rejects_invalid_extra_manifest_paths() {
    for candidate in ["../../etc/passwd", "/etc/passwd", "", ".", "a/../b", "a//b"] {
        let directory = tempfile::tempdir().expect("tempdir");
        test_support::write_chart(directory.path(), "alpha");
        test_support::write_apps_catalog(directory.path(), test_support::APPS);
        test_support::write_e2e_file(
            directory.path(),
            "alpha",
            &format!("applications:\n  alpha:\n    extra_manifests:\n      - \"{candidate}\"\n"),
        );
        let error = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
            .expect_err("invalid extra manifest path");
        assert!(
            matches!(
                error,
                ManifestError::Catalog(CatalogError::InvalidExtraManifest { ref app, ref path })
                    if app == "alpha" && path == &PathBuf::from(candidate)
            ),
            "{candidate:?}: {error:?}"
        );
    }
}

#[test]
fn rejects_invalid_legacy_extra_manifest_path() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_catalogs(
        directory.path(),
        test_support::APPS,
        "apps:\n  alpha:\n    extra_manifests:\n      - ../../etc/passwd\n",
    );
    let error = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect_err("invalid legacy extra manifest path");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::InvalidExtraManifest { ref app, ref path })
                if app == "alpha" && path == &PathBuf::from("../../etc/passwd")
        ),
        "{error:?}"
    );
}

#[test]
fn accepts_valid_legacy_extra_manifest_path() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_catalogs(
        directory.path(),
        test_support::APPS,
        "apps:\n  alpha:\n    extra_manifests:\n      - argo-cd/overlays/production/manifests/repository.cr-agentgateway-dev.yaml\n",
    );
    let manifest = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect("valid legacy extra manifest path");
    assert!(manifest.app("alpha").is_some());
}

#[test]
fn rejects_kustomize_upgrade_metadata() {
    let directory = tempfile::tempdir().expect("tempdir");
    let source_dir = directory.path().join("alpha");
    std::fs::create_dir_all(&source_dir).expect("source dir");
    std::fs::write(
        source_dir.join("kustomization.yaml"),
        "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n",
    )
    .expect("kustomization");
    test_support::write_apps_catalog(
        directory.path(),
        r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
",
    );
    test_support::write_e2e_file(
        directory.path(),
        "alpha",
        "applications:\n  alpha:\n    upgrade:\n      enabled: false\n",
    );

    let error = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect_err("kustomize upgrade rejected");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::UpgradeNotHelm { ref app }) if app == "alpha"
        ),
        "{error:?}"
    );
}

#[test]
fn missing_e2e_prerequisite_in_local_file_is_reported() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_apps_catalog(
        directory.path(),
        r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
",
    );
    test_support::write_e2e_file(
        directory.path(),
        "alpha",
        "applications:\n  alpha:\n    requires:\n      - ghost\n",
    );

    let error = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect_err("missing prerequisite");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::MissingE2eApp { ref app, ref required })
                if app == "alpha" && required == "ghost"
        ),
        "{error:?}"
    );
}

#[test]
fn e2e_file_uses_configured_upgrade_defaults() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_apps_catalog(directory.path(), LOCAL_E2E_APPS);
    test_support::write_e2e_file(directory.path(), "alpha", LOCAL_E2E_METADATA);
    let source = test_support::E2E_FILE_MANIFEST.replace(
        "[telemetry]",
        r#"[catalog.defaults.upgrade]
timeout_seconds = 30
security_profile = "none"
verify_pvc_retention = false

[telemetry]"#,
    );
    let manifest = Manifest::from_toml_str(&source, directory.path()).expect("manifest");
    let upgrade = manifest
        .app("alpha")
        .expect("alpha")
        .upgrade
        .as_ref()
        .expect("upgrade");
    assert_eq!(upgrade.timeout_seconds, 30);
    assert_eq!(upgrade.security_profile, UpgradeSecurityProfile::None);
    assert!(!upgrade.verify_pvc_retention);
}

#[test]
fn configured_upgrade_defaults_reject_unknown_fields() {
    let directory = tempfile::tempdir().expect("tempdir");
    let source = test_support::E2E_FILE_MANIFEST.replace(
        "[telemetry]",
        "[catalog.defaults.upgrade]\ntimeout = 600\n\n[telemetry]",
    );
    let error = Manifest::from_toml_str(&source, directory.path()).expect_err("unknown field");
    assert!(matches!(error, ManifestError::Parse { .. }), "{error:?}");
    let message = error.to_string();
    assert!(message.contains("unknown field"), "{message}");
    assert!(message.contains("timeout"), "{message}");
}

#[test]
fn configured_upgrade_defaults_accept_legacy_aliases() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_apps_catalog(directory.path(), LOCAL_E2E_APPS);
    test_support::write_e2e_file(directory.path(), "alpha", LOCAL_E2E_METADATA);
    let source = test_support::E2E_FILE_MANIFEST.replace(
        "[telemetry]",
        r#"[catalog.defaults.upgrade]
timeoutSeconds = 42
securityProfile = "none"
verifyPvcRetention = false

[telemetry]"#,
    );
    let manifest = Manifest::from_toml_str(&source, directory.path()).expect("manifest");
    let upgrade = manifest
        .app("alpha")
        .expect("alpha")
        .upgrade
        .as_ref()
        .expect("upgrade");
    assert_eq!(upgrade.timeout_seconds, 42);
    assert_eq!(upgrade.security_profile, UpgradeSecurityProfile::None);
    assert!(!upgrade.verify_pvc_retention);
}

#[test]
fn defaults_merge_legacy_fields_over_configured_base() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_catalogs(
        directory.path(),
        r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
",
        r"
defaults:
  upgrade:
    timeoutSeconds: 42
apps:
  alpha:
    upgrade:
      enabled: true
      from_values:
        - values-upgrade-from.yaml
",
    );
    let source = test_support::MANIFEST.replace(
        "[telemetry]",
        r#"[catalog.defaults.upgrade]
timeout_seconds = 30
security_profile = "none"
verify_pvc_retention = true

[telemetry]"#,
    );
    let manifest = Manifest::from_toml_str(&source, directory.path()).expect("manifest");
    let upgrade = manifest
        .app("alpha")
        .expect("alpha")
        .upgrade
        .as_ref()
        .expect("upgrade");
    assert_eq!(upgrade.timeout_seconds, 42);
    assert_eq!(upgrade.security_profile, UpgradeSecurityProfile::None);
    assert!(upgrade.verify_pvc_retention);
}

#[test]
fn helm_repositories_combine_and_reject_duplicate_names() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_catalogs(
        directory.path(),
        test_support::APPS,
        r"
helm_repositories:
  - name: legacy
    url: https://legacy.example
apps:
  alpha: {}
",
    );
    let source = test_support::MANIFEST.replace(
        "e2e = \"e2e.yaml\"",
        r#"e2e = "e2e.yaml"
helm_repositories = [
  { name = "configured", url = "https://configured.example" },
]"#,
    );
    let manifest =
        Manifest::from_toml_str(&source, directory.path()).expect("combined repositories");
    assert_eq!(
        manifest
            .helm_repositories
            .iter()
            .map(|repository| repository.name.as_str())
            .collect::<Vec<_>>(),
        vec!["configured", "legacy"]
    );

    let duplicate_source = source.replace("{ name = \"configured\"", "{ name = \"legacy\"");
    let error = Manifest::from_toml_str(&duplicate_source, directory.path())
        .expect_err("duplicate repository name");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::Duplicate {
                kind: "helm repository",
                ref name,
            }) if name == "legacy"
        ),
        "{error:?}"
    );
}

#[test]
fn rejects_invalid_legacy_helm_repository_url_without_leaking_secrets() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_catalogs(
        directory.path(),
        test_support::APPS,
        r"
helm_repositories:
  - name: bad
    url: ftp://user:secret@example.test/charts
apps:
  alpha: {}
",
    );
    let error = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect_err("invalid legacy URL rejected");
    assert!(
        matches!(error, ManifestError::Catalog(CatalogError::Parse { .. })),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(message.contains("http(s) or oci"), "{message}");
    assert!(!message.contains("user"), "{message}");
    assert!(!message.contains("secret"), "{message}");
    assert!(!message.contains("example.test"), "{message}");
}

#[test]
fn values_schema_omits_e2e_metadata() {
    let schema = super::values_catalog_schema();
    let properties = schema["properties"]
        .as_object()
        .expect("root schema properties");
    for name in ["applications", "applicationSets", "projects", "namespaces"] {
        assert!(properties.contains_key(name), "missing {name} property");
    }
    assert_eq!(
        schema["$schema"], "https://json-schema.org/draft/2020-12/schema",
        "schemas use JSON Schema 2020-12"
    );
    let definitions = schema["$defs"].as_object().expect("schema $defs");
    let application = definitions["CatalogApplication"]
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .expect("CatalogApplication properties");
    assert!(!application.contains_key("e2e"));
    let element = definitions["CatalogApplicationSetElement"]
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .expect("CatalogApplicationSetElement properties");
    assert!(!element.contains_key("e2e"));
    assert!(!definitions.contains_key("E2eApp"));
}

#[test]
fn e2e_file_rejects_unknown_nested_fields() {
    for nested in [
        "  alpha:\n    unexpected_app_field: true\n",
        "  alpha:\n    upgrade:\n      unexpected_upgrade_field: true\n",
        "  alpha:\n    resources:\n      - apiVersion: v1\n        kind: ConfigMap\n        name: demo\n        unexpected_resource_field: true\n",
        "  alpha:\n    prometheus_targets:\n      namespace: alpha\n      service: metrics\n      port: 9090\n      unexpected_targets_field: true\n",
        "  alpha:\n    stale_probe_resources:\n      namespace: alpha\n      unexpected_stale_field: true\n",
    ] {
        let directory = tempfile::tempdir().expect("tempdir");
        test_support::write_chart(directory.path(), "alpha");
        test_support::write_apps_catalog(directory.path(), test_support::APPS);
        let contents = format!("applications:\n{nested}");
        test_support::write_e2e_file(directory.path(), "alpha", &contents);
        let error = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
            .expect_err("unknown nested e2e field");
        assert!(
            matches!(error, ManifestError::Catalog(CatalogError::Parse { .. })),
            "{error:?}"
        );
        assert!(error.to_string().contains("unknown field"), "{error}");
    }
}

#[test]
fn e2e_file_schema_describes_applications() {
    let schema = super::e2e_file_schema();
    assert_eq!(
        schema["$schema"], "https://json-schema.org/draft/2020-12/schema",
        "schemas use JSON Schema 2020-12"
    );
    assert_eq!(schema["additionalProperties"], false);
    let properties = schema["properties"]
        .as_object()
        .expect("root schema properties");
    assert!(properties.contains_key("applications"));
    let definitions = schema["$defs"].as_object().expect("schema $defs");
    for name in [
        "E2eApp",
        "CatalogUpgrade",
        "CatalogResourceRef",
        "CatalogPrometheusTargets",
        "CatalogStaleProbeResources",
    ] {
        assert_eq!(
            definitions[name]["additionalProperties"], false,
            "{name} must reject unknown fields"
        );
    }
    let e2e_app = definitions["E2eApp"]
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .expect("E2eApp properties");
    for name in [
        "probe",
        "requires",
        "resources",
        "prometheus_targets",
        "timeout_seconds",
        "requires_fresh_image",
        "requires_containerd_config",
        "stale_probe_resources",
        "retry_limit",
        "upgrade",
        "extra_manifests",
    ] {
        assert!(e2e_app.contains_key(name), "missing E2eApp.{name}");
    }
    let upgrade = definitions["CatalogUpgrade"]
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .expect("CatalogUpgrade properties");
    for name in [
        "enabled",
        "from_values",
        "container",
        "data_path",
        "timeout_seconds",
        "security_profile",
        "verify_pvc_retention",
    ] {
        assert!(upgrade.contains_key(name), "missing CatalogUpgrade.{name}");
    }
}

#[test]
fn converts_application_set_elements_with_project_and_namespace_fallbacks() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "group");
    test_support::write_catalogs(
        directory.path(),
        r#"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
  - name: beta
    destinations:
      - namespace: beta
namespaces:
  - name: alpha
  - name: beta
  - name: custom-namespace
applications: []
applicationSets:
  - name: group
    annotations:
      argocd.argoproj.io/sync-wave: "2"
    project: beta
    source:
      repoURL: https://github.com/example/k8s
      targetRevision: HEAD
      path: group
    elements:
      - name: alpha
        project: alpha
        namespace: custom-namespace
        valueFile: values-custom.yaml
      - name: beta
        valueFile: values-default.yaml
"#,
        r"
apps:
  alpha: {}
  beta: {}
",
    );

    let manifest = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect("catalog manifest");

    let alpha = manifest.app("alpha").expect("alpha");
    assert_eq!(alpha.namespace.as_str(), "custom-namespace");
    assert_eq!(alpha.project.as_ref().expect("project").as_str(), "alpha");
    assert_eq!(alpha.source, PathBuf::from("group"));
    assert_eq!(alpha.renderer, RendererKind::Helm);
    assert_eq!(alpha.values, vec![PathBuf::from("values-custom.yaml")]);
    assert!(alpha.annotations.is_empty());
    assert!(alpha.sync_policy.automated);
    assert!(alpha.sync_policy.prune);
    assert!(alpha.sync_policy.self_heal);

    let beta = manifest.app("beta").expect("beta");
    assert_eq!(beta.namespace.as_str(), "beta");
    assert_eq!(beta.project.as_ref().expect("project").as_str(), "beta");
    assert_eq!(beta.source, PathBuf::from("group"));
    assert_eq!(beta.values, vec![PathBuf::from("values-default.yaml")]);
    assert!(beta.annotations.is_empty());
}

#[test]
fn duplicate_names_between_applications_and_application_sets_are_rejected() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_catalogs(
        directory.path(),
        r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
applicationSets:
  - name: group
    project: alpha
    source:
      path: alpha
    elements:
      - name: alpha
        valueFile: values.yaml
",
        r"
apps:
  alpha: {}
",
    );
    let error =
        Manifest::from_toml_str(test_support::MANIFEST, directory.path()).expect_err("duplicate");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::Duplicate { kind, ref name })
                if kind == "application" && name == "alpha"
        ),
        "{error:?}"
    );
}

#[test]
fn application_set_element_without_project_is_rejected() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "group");
    test_support::write_catalogs(
        directory.path(),
        r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications: []
applicationSets:
  - name: group
    source:
      path: group
    elements:
      - name: alpha
        valueFile: values.yaml
",
        r"
apps:
  alpha: {}
",
    );
    let error = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect_err("missing project");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::MissingApplicationSetProject {
                ref application_set,
                ref element,
            }) if application_set == "group" && element == "alpha"
        ),
        "{error:?}"
    );
}

#[test]
fn rejects_mixed_native_and_catalog_definitions() {
    let directory = tempfile::tempdir().expect("tempdir");
    let source = format!(
        "{}\n[[apps]]\nname = \"alpha\"\nnamespace = \"alpha\"\nsource = \"alpha\"\n",
        test_support::MANIFEST
    );
    let error = Manifest::from_toml_str(&source, directory.path()).expect_err("mixed mode");
    assert!(
        matches!(error, ManifestError::Invalid { ref message } if message.contains("catalog mode")),
        "{error:?}"
    );
}

#[test]
fn missing_e2e_application_is_reported() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_catalogs(
        directory.path(),
        r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
",
        r"
apps:
  missing: {}
",
    );
    let error =
        Manifest::from_toml_str(test_support::MANIFEST, directory.path()).expect_err("missing app");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::MissingApplication { ref app, .. })
                if app == "missing"
        ),
        "{error:?}"
    );
}

#[test]
fn missing_project_is_reported() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_catalogs(
        directory.path(),
        r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: ghost
    source:
      path: alpha
",
        r"
apps:
  alpha: {}
",
    );
    let error = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect_err("missing project");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::MissingProject { ref project, .. })
                if project == "ghost"
        ),
        "{error:?}"
    );
}

#[test]
fn missing_destination_namespace_is_reported() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_catalogs(
        directory.path(),
        r"
projects:
  - name: alpha
    destinations: []
namespaces: []
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
",
        r"
apps:
  alpha: {}
",
    );
    let error = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect_err("missing namespace");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::MissingNamespace { ref app, ref project })
                if app == "alpha" && project == "alpha"
        ),
        "{error:?}"
    );
}

#[test]
fn wildcard_destination_namespace_is_rejected() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_catalogs(
        directory.path(),
        r#"
projects:
  - name: alpha
    destinations:
      - namespace: "*"
namespaceResourceBlacklist: []
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
"#,
        r"
apps:
  alpha: {}
",
    );
    let error = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect_err("wildcard namespace");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::WildcardNamespace { ref app, ref project })
                if app == "alpha" && project == "alpha"
        ),
        "{error:?}"
    );
}

#[test]
fn missing_e2e_prerequisite_is_reported() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_catalogs(
        directory.path(),
        r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
namespaces:
  - name: alpha
applications:
  - name: alpha
    project: alpha
    source:
      path: alpha
",
        r"
apps:
  alpha:
    requires:
      - missing
",
    );
    let error = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect_err("missing prerequisite");
    assert!(
        matches!(
            error,
            ManifestError::Catalog(CatalogError::MissingE2eApp { ref required, .. })
                if required == "missing"
        ),
        "{error:?}"
    );
}

#[test]
fn serializes_catalog_manifests_as_native_suites() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_catalogs(directory.path(), test_support::APPS, test_support::E2E);

    let manifest = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect("catalog manifest");
    assert!(manifest.catalog.is_some());

    let serialized = toml::to_string(&manifest).expect("serialize manifest");
    assert!(!serialized.contains("[catalog]"), "{serialized}");

    let reloaded = Manifest::from_toml_str(&serialized, directory.path()).expect("native manifest");
    assert!(reloaded.catalog.is_none());
    assert_eq!(
        reloaded
            .apps
            .iter()
            .map(|app| app.name.as_str())
            .collect::<Vec<_>>(),
        manifest
            .apps
            .iter()
            .map(|app| app.name.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        reloaded
            .projects
            .iter()
            .map(|project| project.name.as_str())
            .collect::<Vec<_>>(),
        manifest
            .projects
            .iter()
            .map(|project| project.name.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        reloaded
            .namespaces
            .iter()
            .map(|namespace| namespace.name.as_str())
            .collect::<Vec<_>>(),
        manifest
            .namespaces
            .iter()
            .map(|namespace| namespace.name.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn catalog_paths_are_shared_inputs() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_catalogs(directory.path(), test_support::APPS, test_support::E2E);

    let manifest = Manifest::from_toml_str(test_support::MANIFEST, directory.path())
        .expect("catalog manifest");
    assert_eq!(
        manifest.project.shared_paths,
        vec![PathBuf::from("apps.yaml"), PathBuf::from("e2e.yaml")]
    );

    // An already-listed catalogue path must not be added twice, and a
    // configured shared values file is shared as well.
    let source = test_support::MANIFEST
        .replace(
            "root = \".\"",
            "root = \".\"\nshared_paths = [\"apps.yaml\"]",
        )
        .replace(
            "e2e = \"e2e.yaml\"",
            "e2e = \"e2e.yaml\"\ncommon_values = \"values-common.yaml\"",
        );
    let manifest = Manifest::from_toml_str(&source, directory.path()).expect("catalog manifest");
    assert_eq!(
        manifest.project.shared_paths,
        vec![
            PathBuf::from("apps.yaml"),
            PathBuf::from("e2e.yaml"),
            PathBuf::from("values-common.yaml"),
        ]
    );
}

#[test]
fn chart_local_e2e_on_application_set_elements_selects_and_converts() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "group");
    test_support::write_apps_catalog(
        directory.path(),
        r"
projects:
  - name: alpha
    destinations:
      - namespace: alpha
  - name: beta
    destinations:
      - namespace: beta
namespaces:
  - name: alpha
  - name: beta
applications: []
applicationSets:
  - name: group
    project: beta
    source:
      path: group
    elements:
      - name: alpha
        project: alpha
        valueFile: values-alpha.yaml
      - name: beta
        valueFile: values-beta.yaml
",
    );
    test_support::write_e2e_file(
        directory.path(),
        "group",
        r"
applications:
  alpha:
    requires:
      - beta
  beta: {}
",
    );

    let manifest = Manifest::from_toml_str(test_support::E2E_FILE_MANIFEST, directory.path())
        .expect("appset e2e file manifest");
    let alpha = manifest.app("alpha").expect("alpha");
    assert_eq!(alpha.values, vec![PathBuf::from("values-alpha.yaml")]);
    assert_eq!(
        alpha
            .requires
            .iter()
            .map(AppName::as_str)
            .collect::<Vec<_>>(),
        vec!["beta"]
    );
    assert!(manifest.app("beta").is_some());
}

#[test]
fn chart_local_e2e_files_are_not_shared_paths() {
    let directory = tempfile::tempdir().expect("tempdir");
    test_support::write_chart(directory.path(), "alpha");
    test_support::write_apps_catalog(directory.path(), test_support::APPS);
    test_support::write_e2e_file(directory.path(), "alpha", "applications:\n  alpha: {}\n");
    let source = test_support::E2E_FILE_MANIFEST.replace(
        "e2e_file = \"tests/e2e.yaml\"",
        "e2e_file = \"tests/e2e.yaml\"\ncommon_values = \"values-common.yaml\"",
    );
    let manifest = Manifest::from_toml_str(&source, directory.path()).expect("local e2e catalog");
    assert_eq!(
        manifest.project.shared_paths,
        vec![
            PathBuf::from("apps.yaml"),
            PathBuf::from("values-common.yaml"),
        ]
    );
}
