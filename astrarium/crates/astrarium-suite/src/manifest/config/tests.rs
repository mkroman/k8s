//! Configuration default tests.

use super::super::test_support::base_manifest;
use super::super::{Manifest, ManifestError};

#[test]
fn registry_defaults_have_mirrors() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = Manifest::from_toml_str(&base_manifest(""), dir.path()).unwrap();
    assert_eq!(manifest.registry.mirrors.len(), 4);
    assert_eq!(manifest.registry.mirrors[0].endpoint, "http://{host}:5000");
}

#[test]
fn the_cluster_name_defaults_to_astrarium() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = Manifest::from_toml_str(&base_manifest(""), dir.path()).unwrap();
    assert_eq!(manifest.cluster.name.as_str(), "astrarium");
}

#[test]
fn an_invalid_cluster_name_is_rejected_at_parse_time() {
    let dir = tempfile::tempdir().unwrap();
    let source = format!("{}\n[cluster]\nname = \"Bad_Name\"\n", base_manifest(""));
    let error = Manifest::from_toml_str(&source, dir.path()).unwrap_err();
    assert!(matches!(error, ManifestError::Parse { .. }), "{error}");
    let message = error.to_string();
    assert!(message.contains("invalid cluster name"), "{message}");
    assert!(message.contains("Bad_Name"), "{message}");
}
