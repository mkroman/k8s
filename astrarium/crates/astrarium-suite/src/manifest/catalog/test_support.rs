//! Shared fixtures for the catalogue unit tests.

use std::fs;
use std::path::{Path, PathBuf};

use crate::manifest::ResourceKind;

/// A minimal manifest that opts into the catalogue adapter.
pub(super) const MANIFEST: &str = r#"
[project]
name = "test"
root = "."

[catalog]
apps = "apps.yaml"
e2e = "e2e.yaml"

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []
"#;

/// Writes the production and e2e catalogues into `directory`.
pub(super) fn write_catalogs(directory: &Path, apps: &str, e2e: &str) {
    fs::write(directory.join("apps.yaml"), apps).expect("apps catalog");
    fs::write(directory.join("e2e.yaml"), e2e).expect("e2e catalog");
}

/// The repository checkout that contains `astrarium.toml`.
pub(super) fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// Renders resource kinds as `(group, kind)` pairs for assertions.
pub(super) fn kinds(kinds: &[ResourceKind]) -> Vec<(&str, &str)> {
    kinds
        .iter()
        .map(|kind| (kind.group.as_str(), kind.kind.as_str()))
        .collect()
}
