//! Helpers for mutating and inspecting dynamic Kubernetes objects.

use kube::core::DynamicObject;
use serde_json::Value;

use super::spec::ResourceType;

/// Builds a minimal [`DynamicObject`] for a resource and name.
#[must_use]
pub fn object(resource: ResourceType, namespace: Option<&str>, name: &str) -> DynamicObject {
    let mut object = DynamicObject::new(name, &resource.api_resource());
    if let Some(namespace) = namespace {
        object.metadata.namespace = Some(namespace.to_owned());
    }
    object
}

/// Returns whether the object reports the named condition with status `True`.
///
/// A missing `status`, a missing `conditions` list, a non-array `conditions`
/// value and malformed entries all read as `false`, because the Kubernetes API
/// omits fields it has not populated yet.
#[must_use]
pub fn condition_is_true(object: &DynamicObject, condition: &str) -> bool {
    object
        .data
        .pointer("/status/conditions")
        .and_then(Value::as_array)
        .is_some_and(|conditions| {
            conditions.iter().any(|entry| {
                entry.get("type").and_then(Value::as_str) == Some(condition)
                    && entry.get("status").and_then(Value::as_str) == Some("True")
            })
        })
}

/// Returns whether a `CustomResourceDefinition` reports the `Established`
/// condition.
#[must_use]
pub fn crd_established(object: &DynamicObject) -> bool {
    condition_is_true(object, "Established")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dynamic_object(value: Value) -> DynamicObject {
        serde_json::from_value(value).expect("dynamic object")
    }

    fn crd_with_conditions(conditions: &Value) -> DynamicObject {
        dynamic_object(serde_json::json!({
            "apiVersion": "apiextensions.k8s.io/v1",
            "kind": "CustomResourceDefinition",
            "metadata": {"name": "widgets.example.com"},
            "status": {"conditions": conditions},
        }))
    }

    #[test]
    fn condition_matching_requires_true() {
        let object = crd_with_conditions(&serde_json::json!([
            {"type": "Established", "status": "True"},
            {"type": "NamesAccepted", "status": "True"},
        ]));
        assert!(condition_is_true(&object, "Established"));
        assert!(condition_is_true(&object, "NamesAccepted"));
        assert!(!condition_is_true(&object, "Terminating"));
    }

    #[test]
    fn condition_matching_rejects_a_false_status() {
        let object = crd_with_conditions(&serde_json::json!([
            {"type": "Established", "status": "False"},
        ]));
        assert!(!condition_is_true(&object, "Established"));
    }

    #[test]
    fn condition_matching_rejects_a_missing_type() {
        let object = crd_with_conditions(&serde_json::json!([
            {"type": "NamesAccepted", "status": "True"},
        ]));
        assert!(!condition_is_true(&object, "Established"));
    }

    #[test]
    fn condition_matching_is_tolerant_of_malformed_status() {
        let no_status = dynamic_object(serde_json::json!({
            "apiVersion": "apiextensions.k8s.io/v1",
            "kind": "CustomResourceDefinition",
            "metadata": {"name": "widgets.example.com"},
        }));
        assert!(!condition_is_true(&no_status, "Established"));

        let no_conditions = dynamic_object(serde_json::json!({
            "apiVersion": "apiextensions.k8s.io/v1",
            "kind": "CustomResourceDefinition",
            "metadata": {"name": "widgets.example.com"},
            "status": {},
        }));
        assert!(!condition_is_true(&no_conditions, "Established"));

        let non_array_conditions = dynamic_object(serde_json::json!({
            "apiVersion": "apiextensions.k8s.io/v1",
            "kind": "CustomResourceDefinition",
            "metadata": {"name": "widgets.example.com"},
            "status": {"conditions": {"type": "Established", "status": "True"}},
        }));
        assert!(!condition_is_true(&non_array_conditions, "Established"));

        let malformed_entries = crd_with_conditions(&serde_json::json!([
            {"type": "Established"},
            {"status": "True"},
            "Established",
        ]));
        assert!(!condition_is_true(&malformed_entries, "Established"));
    }

    #[test]
    fn crd_established_requires_the_true_condition() {
        let established = crd_with_conditions(&serde_json::json!([
            {"type": "Established", "status": "True"},
        ]));
        let pending = crd_with_conditions(&serde_json::json!([
            {"type": "Established", "status": "False"},
        ]));
        assert!(crd_established(&established));
        assert!(!crd_established(&pending));
    }
}
