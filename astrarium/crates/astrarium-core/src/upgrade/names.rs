//! Rollout namespace, release and marker names plus rendered values files.

use std::fs;
use std::path::Path;

use sha2::{Digest as _, Sha256};

use astrarium_suite::manifest::AppSpec;
use astrarium_suite::types::NamespaceName;

use super::UpgradeError;

/// Derives the rollout namespace and Helm release from the app and run ID.
pub(super) fn rollout_names(
    app: &AppSpec,
    run_id: &str,
) -> Result<(NamespaceName, String), UpgradeError> {
    let digest = Sha256::digest(run_id.as_bytes());
    let mut suffix = String::with_capacity(8);
    for byte in &digest[..4] {
        use std::fmt::Write as _;
        let _ = write!(suffix, "{byte:02x}");
    }
    let namespace = format!("{}-rollout-{}", app.namespace.as_str(), suffix);
    let namespace = NamespaceName::new(namespace.clone()).map_err(|error| {
        UpgradeError::Check(format!(
            "the upgrade test cannot derive a namespace from {namespace:?}: {error}"
        ))
    })?;
    Ok((namespace, format!("{}-rollout-{}", app.name, suffix)))
}

/// Returns the marker path below `data_path`, ignoring a trailing slash.
pub(super) fn marker_path(data_path: &str) -> String {
    format!("{}/.e2e-rollout", data_path.trim_end_matches('/'))
}

/// Turns the `e2e` probe off in the given values without touching the rest.
pub(super) fn disable_e2e(mut values: serde_json::Value) -> serde_json::Value {
    let Some(object) = values.as_object_mut() else {
        return serde_json::json!({"e2e": {"enabled": false}});
    };
    match object.get_mut("e2e") {
        Some(serde_json::Value::Object(e2e)) => {
            e2e.insert("enabled".to_owned(), serde_json::Value::Bool(false));
        }
        _ => {
            object.insert("e2e".to_owned(), serde_json::json!({"enabled": false}));
        }
    }
    values
}

/// Writes rendered values as pretty JSON for `helm --values`.
pub(super) fn write_values(path: &Path, values: &serde_json::Value) -> Result<(), UpgradeError> {
    let encoded = serde_json::to_vec_pretty(values).map_err(|source| {
        UpgradeError::io(
            path,
            std::io::Error::new(std::io::ErrorKind::InvalidData, source),
        )
    })?;
    fs::write(path, encoded).map_err(|source| UpgradeError::io(path, source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upgrade::test_support;

    #[test]
    fn disabling_e2e_preserves_the_rest_of_the_values() {
        let values = disable_e2e(serde_json::json!({
            "e2e": {"enabled": true, "probeImage": "busybox"},
            "replicaCount": 1,
        }));
        assert_eq!(values["e2e"]["enabled"], serde_json::Value::Bool(false));
        assert_eq!(values["e2e"]["probeImage"], "busybox");
        assert_eq!(values["replicaCount"], 1);
    }

    #[test]
    fn rollout_names_are_deterministic_and_shaped_from_the_app() {
        let (_directory, manifest) = test_support::manifest();
        let app = manifest.app("demo").expect("app");

        let (namespace, release) = rollout_names(app, "run-1").expect("names");
        let (repeated_namespace, repeated_release) = rollout_names(app, "run-1").expect("names");
        let (other_namespace, other_release) = rollout_names(app, "run-2").expect("names");

        // sha256("run-1") starts with 4e65d3fb, so the suffix is stable.
        let expected_namespace = format!("{}-rollout-4e65d3fb", app.namespace.as_str());
        let expected_release = format!("{}-rollout-4e65d3fb", app.name);
        assert_eq!(namespace.as_str(), expected_namespace);
        assert_eq!(release, expected_release);
        assert_eq!(repeated_namespace, namespace);
        assert_eq!(repeated_release, release);
        assert_ne!(other_namespace, namespace);
        assert_ne!(other_release, release);
    }

    #[test]
    fn marker_path_ignores_a_trailing_slash() {
        assert_eq!(marker_path("/data"), "/data/.e2e-rollout");
        assert_eq!(marker_path("/data/"), "/data/.e2e-rollout");
        assert_eq!(marker_path("/data///"), "/data/.e2e-rollout");
    }
}
