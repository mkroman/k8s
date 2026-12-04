//! Kubernetes Namespace builders.

use k8s_openapi::api::core::v1::Namespace;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

use astrarium_suite::manifest::NamespaceSpec;

/// Builds a Kubernetes Namespace from a manifest entry.
#[must_use]
pub fn namespace(spec: &NamespaceSpec) -> Namespace {
    Namespace {
        metadata: ObjectMeta {
            name: Some(spec.name.to_string()),
            labels: (!spec.labels.is_empty()).then(|| spec.labels.clone()),
            annotations: (!spec.annotations.is_empty()).then(|| spec.annotations.clone()),
            ..ObjectMeta::default()
        },
        ..Namespace::default()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use astrarium_suite::manifest::Manifest;

    use super::*;

    const MANIFEST: &str = r#"
[project]
name = "suite"
root = "."

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []

[[namespaces]]
name = "demo"
labels = { "pod-security.kubernetes.io/enforce" = "restricted" }
annotations = { "example.test/owner" = "suite" }
"#;

    fn fixture() -> Manifest {
        Manifest::from_toml_str(MANIFEST, Path::new(".")).expect("manifest")
    }

    #[test]
    fn namespace_carries_labels_and_annotations() {
        let manifest = fixture();
        let spec = manifest.namespace("demo").expect("namespace");
        let resource = namespace(spec);
        assert_eq!(resource.metadata.name.as_deref(), Some("demo"));
        assert_eq!(
            resource
                .metadata
                .labels
                .as_ref()
                .and_then(|labels| labels.get("pod-security.kubernetes.io/enforce"))
                .map(String::as_str),
            Some("restricted")
        );
        assert_eq!(
            resource
                .metadata
                .annotations
                .as_ref()
                .and_then(|annotations| annotations.get("example.test/owner"))
                .map(String::as_str),
            Some("suite")
        );
    }
}
