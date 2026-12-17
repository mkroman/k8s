//! Fixtures shared by the run module tests.

use std::path::Path;

use serde_json::Value;

use astrarium_suite::manifest::Manifest;

/// Builds a one-app manifest.
///
/// `extra` is appended to the `[[apps]]` table, so tests can set resources,
/// sync policies and stale probe settings.
#[must_use]
pub(crate) fn test_manifest(extra: &str) -> Manifest {
    let source = format!(
        r#"
[project]
name = "test"
root = "."

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []

[[projects]]
name = "demo"
destinations = [{{ namespace = "demo" }}]

[[namespaces]]
name = "demo"

[[apps]]
name = "demo"
namespace = "demo"
project = "demo"
source = "demo"
renderer = "kustomize"
{extra}
"#
    );
    Manifest::from_toml_str(&source, Path::new(".")).expect("test manifest")
}

/// Returns a healthy Application status at `revision`.
#[must_use]
pub(crate) fn healthy(revision: &str) -> Value {
    serde_json::json!({
        "health": {"status": "Healthy"},
        "sync": {"status": "Synced", "revision": revision},
    })
}

/// Returns a failed Application sync operation status.
#[must_use]
pub(crate) fn failed(retry_count: i64, message: &str) -> Value {
    serde_json::json!({
        "health": {"status": "Degraded"},
        "sync": {"status": "OutOfSync"},
        "operationState": {
            "phase": "Failed",
            "retryCount": retry_count,
            "message": message,
        },
    })
}
