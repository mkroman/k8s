//! Shared fixtures for the catalogue unit tests.

use std::fs;
use std::path::Path;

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

/// A minimal manifest that opts into chart-local e2e metadata files.
pub(super) const E2E_FILE_MANIFEST: &str = r#"
[project]
name = "test"
root = "."

[catalog]
apps = "apps.yaml"
e2e_file = "tests/e2e.yaml"

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []
"#;

/// A minimal production catalogue with one application.
pub(super) const APPS: &str = r"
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
";

/// A minimal e2e catalogue that selects the application in [`APPS`].
pub(super) const E2E: &str = r"
apps:
  alpha: {}
";

/// Writes the production and e2e catalogues into `directory`.
pub(super) fn write_catalogs(directory: &Path, apps: &str, e2e: &str) {
    fs::write(directory.join("apps.yaml"), apps).expect("apps catalog");
    fs::write(directory.join("e2e.yaml"), e2e).expect("e2e catalog");
}

/// Writes the production catalogue into `directory`.
pub(super) fn write_apps_catalog(directory: &Path, apps: &str) {
    fs::write(directory.join("apps.yaml"), apps).expect("apps catalog");
}

/// Writes a source-relative `tests/e2e.yaml` metadata file.
pub(super) fn write_e2e_file(directory: &Path, source: &str, contents: &str) {
    let tests = directory.join(source).join("tests");
    fs::create_dir_all(&tests).expect("tests directory");
    fs::write(tests.join("e2e.yaml"), contents).expect("e2e metadata file");
}

/// Creates a Helm chart source for a catalogue application.
pub(super) fn write_chart(directory: &Path, name: &str) {
    let chart = directory.join(name);
    fs::create_dir_all(&chart).expect("chart directory");
    fs::write(
        chart.join("Chart.yaml"),
        format!("apiVersion: v2\nname: {name}\nversion: 0.1.0\n"),
    )
    .expect("chart metadata");
}

/// Renders resource kinds as `(group, kind)` pairs for assertions.
#[must_use]
pub(super) fn kinds(kinds: &[ResourceKind]) -> Vec<(&str, &str)> {
    kinds
        .iter()
        .map(|kind| (kind.group.as_str(), kind.kind.as_str()))
        .collect()
}
