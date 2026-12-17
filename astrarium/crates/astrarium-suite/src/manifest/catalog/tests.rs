//! Unit tests for the YAML catalogue adapter.

use std::path::PathBuf;

use super::CatalogError;
use super::load;
use super::model::E2eCatalog;
use super::test_support;
use crate::manifest::{Manifest, ManifestError, RendererKind, UpgradeSecurityProfile};
use crate::{AppName, NamespaceName};

#[test]
fn converts_the_repository_catalogues() {
    let root = test_support::repository_root();
    let manifest = Manifest::load(root.join("astrarium.toml")).expect("repository manifest");

    let e2e: E2eCatalog = load::read_yaml(&root.join("hack/e2e/apps.yaml")).expect("e2e catalog");
    for (name, expected) in &e2e.apps {
        let app = manifest.app(name).unwrap_or_else(|| {
            panic!("{name:?} is in the e2e catalog but not converted");
        });
        assert_eq!(
            app.requires.iter().map(AppName::as_str).collect::<Vec<_>>(),
            expected.requires
        );
        assert_eq!(app.requires_fresh_image, expected.requires_fresh_image);
        assert_eq!(
            app.requires_containerd_config,
            expected.requires_containerd_config
        );
        assert_eq!(app.timeout_seconds, expected.timeout_seconds);
        assert_eq!(app.resources.len(), expected.resources.len());
        let resource_pairs = app.resources.iter().zip(&expected.resources);
        for (actual, expected) in resource_pairs {
            assert_eq!(actual.api_version, expected.api_version);
            assert_eq!(actual.kind, expected.kind);
            assert_eq!(
                actual.namespace.as_ref().map(NamespaceName::as_str),
                expected.namespace.as_deref()
            );
            assert_eq!(actual.name, expected.name);
        }
        match (&app.prometheus_targets, &expected.prometheus_targets) {
            (Some(actual), Some(expected)) => {
                assert_eq!(actual.namespace.as_str(), expected.namespace);
                assert_eq!(actual.service, expected.service);
                assert_eq!(actual.port, expected.port);
                assert_eq!(actual.jobs, expected.jobs);
            }
            (None, None) => {}
            (actual, expected) => {
                panic!("Prometheus targets differ for {name}: {actual:?} vs {expected:?}");
            }
        }
        match (&app.stale_probe_resources, &expected.stale_probe_resources) {
            (Some(actual), Some(expected)) => {
                assert_eq!(actual.namespace.as_str(), expected.namespace);
                assert_eq!(actual.resource_names, expected.resource_names);
                assert_eq!(actual.pod_label_selectors, expected.pod_label_selectors);
            }
            (None, None) => {}
            (actual, expected) => {
                panic!("stale probe resources differ for {name}: {actual:?} vs {expected:?}");
            }
        }
    }

    assert_eq!(
        manifest
            .app("spegel")
            .expect("spegel")
            .sync_policy
            .retry_limit,
        0
    );
    assert_eq!(
        manifest
            .app("mosquitto")
            .expect("mosquitto")
            .sync_policy
            .retry_limit,
        20
    );

    assert_eq!(
        manifest.app("stalwart").expect("stalwart").common_values,
        Some(PathBuf::from("hack/e2e/values-common.yaml"))
    );
    let upgrade = manifest
        .app("stalwart")
        .expect("stalwart")
        .upgrade
        .as_ref()
        .expect("stalwart upgrade test");
    assert!(upgrade.enabled);
    assert_eq!(upgrade.container.as_deref(), Some("stalwart"));
    assert_eq!(
        upgrade.from_values,
        vec![PathBuf::from("values-upgrade-from.yaml")]
    );
    assert_eq!(upgrade.data_path.as_deref(), Some("/var/lib/stalwart"));
    assert_eq!(upgrade.timeout_seconds, 600);
    assert_eq!(upgrade.security_profile, UpgradeSecurityProfile::Restricted);
    assert!(upgrade.verify_pvc_retention);
    assert!(
        manifest
            .app("mosquitto")
            .expect("mosquitto")
            .upgrade
            .is_none()
    );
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
