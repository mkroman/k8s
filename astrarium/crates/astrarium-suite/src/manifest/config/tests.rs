//! Configuration default tests.

use super::super::test_support;
use super::super::{Manifest, ManifestError};

#[test]
fn registry_defaults_have_mirrors() {
    let dir = tempfile::tempdir().expect("create temporary directory");
    let manifest = Manifest::from_toml_str(&test_support::base_manifest(""), dir.path())
        .expect("parse manifest");
    assert_eq!(manifest.registry.mirrors.len(), 4);
    assert_eq!(manifest.registry.mirrors[0].endpoint, "http://{host}:5000");
}

#[test]
fn the_cluster_name_defaults_to_astrarium() {
    let dir = tempfile::tempdir().expect("create temporary directory");
    let manifest = Manifest::from_toml_str(&test_support::base_manifest(""), dir.path())
        .expect("parse manifest");
    assert_eq!(manifest.cluster.name.as_str(), "astrarium");
}

#[test]
fn an_invalid_cluster_name_is_rejected_at_parse_time() {
    let dir = tempfile::tempdir().expect("create temporary directory");
    let source = format!(
        "{}\n[cluster]\nname = \"Bad_Name\"\n",
        test_support::base_manifest("")
    );
    let error =
        Manifest::from_toml_str(&source, dir.path()).expect_err("invalid cluster name rejected");
    assert!(matches!(error, ManifestError::Parse { .. }), "{error}");
    let message = error.to_string();
    assert!(message.contains("invalid cluster name"), "{message}");
    assert!(message.contains("Bad_Name"), "{message}");
}

#[test]
fn image_operations_default_to_off() {
    let dir = tempfile::tempdir().expect("create temporary directory");
    let manifest = Manifest::from_toml_str(&test_support::base_manifest(""), dir.path())
        .expect("parse manifest");
    assert!(!manifest.cluster.preflight_images);
    assert!(!manifest.cluster.prepull_host_images);
}

#[test]
fn image_operations_can_be_enabled() {
    let dir = tempfile::tempdir().expect("create temporary directory");
    let source = format!(
        "{}\n[cluster]\npreflight_images = true\nprepull_host_images = true\n",
        test_support::base_manifest("")
    );
    let manifest = Manifest::from_toml_str(&source, dir.path()).expect("parse manifest");
    assert!(manifest.cluster.preflight_images);
    assert!(manifest.cluster.prepull_host_images);
}
