//! Splitting rendered YAML into Kubernetes objects.
//!
//! Renderers and the Argo CD installer both need to validate that a stream of
//! YAML documents contains real Kubernetes objects instead of arbitrary YAML.
//! The parsing lives here so that callers share one definition of a valid
//! document without depending on a renderer.

use serde::Deserialize as _;
use thiserror::Error;

/// An error while parsing rendered Kubernetes manifests.
#[derive(Debug, Error)]
pub enum DocumentError {
    /// A document is not valid YAML.
    #[error("invalid rendered YAML: {0}")]
    Yaml(#[from] yaml_serde::Error),
    /// A document is not a Kubernetes object.
    #[error("invalid rendered output: {message}")]
    InvalidObject {
        /// The problem.
        message: String,
    },
}

impl DocumentError {
    fn object(message: impl Into<String>) -> Self {
        Self::InvalidObject {
            message: message.into(),
        }
    }
}

/// Splits rendered YAML into Kubernetes objects.
///
/// Empty documents are ignored. Every non-empty document must be a mapping
/// with string `apiVersion` and `kind` fields. A `kind: List` document is
/// expanded so that the result counts individual objects.
///
/// # Errors
///
/// Returns [`DocumentError::Yaml`] when a document is not valid YAML and
/// [`DocumentError::InvalidObject`] when a document is not a Kubernetes object.
pub fn split_kubernetes_documents(source: &str) -> Result<Vec<serde_json::Value>, DocumentError> {
    let mut documents = Vec::new();
    for document in yaml_serde::Deserializer::from_str(source) {
        let value = serde_json::Value::deserialize(document)?;
        collect_documents(value, &mut documents)?;
    }
    Ok(documents)
}

fn collect_documents(
    value: serde_json::Value,
    documents: &mut Vec<serde_json::Value>,
) -> Result<(), DocumentError> {
    match value {
        serde_json::Value::Null => Ok(()),
        serde_json::Value::Object(object) => {
            let kind = object
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    DocumentError::object("a Kubernetes object needs a string `kind`")
                })?;
            let api_version = object
                .get("apiVersion")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    DocumentError::object(format!("{kind} needs a string `apiVersion`"))
                })?;
            if api_version.trim().is_empty() {
                return Err(DocumentError::object(format!(
                    "{kind} has an empty `apiVersion`"
                )));
            }

            if kind == "List" {
                let items = object
                    .get("items")
                    .and_then(serde_json::Value::as_array)
                    .ok_or_else(|| {
                        DocumentError::object("a List document needs an array `items`")
                    })?;
                for item in items {
                    collect_documents(item.clone(), documents)?;
                }
                Ok(())
            } else {
                documents.push(serde_json::Value::Object(object));
                Ok(())
            }
        }
        other => Err(DocumentError::object(format!(
            "expected a Kubernetes object mapping, found {}",
            json_type(&other)
        ))),
    }
}

/// Returns a human-readable JSON type name.
#[must_use]
pub fn json_type(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "a boolean",
        serde_json::Value::Number(_) => "a number",
        serde_json::Value::String(_) => "a string",
        serde_json::Value::Array(_) => "a sequence",
        serde_json::Value::Object(_) => "a mapping",
    }
}

/// Counts Kubernetes objects in rendered YAML.
///
/// # Errors
///
/// Returns the same errors as [`split_kubernetes_documents`].
pub fn manifest_count(source: &str) -> Result<usize, DocumentError> {
    Ok(split_kubernetes_documents(source)?.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_validates_documents() {
        let source = r"
# a comment
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: demo
---
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: demo
";
        let documents = split_kubernetes_documents(source).expect("documents");
        assert_eq!(documents.len(), 2);
        assert_eq!(documents[0]["kind"], "ConfigMap");
        assert_eq!(documents[1]["kind"], "Deployment");
    }

    #[test]
    fn expands_list_documents() {
        let source = r"
apiVersion: v1
kind: List
items:
  - apiVersion: v1
    kind: ConfigMap
    metadata:
      name: one
  - apiVersion: v1
    kind: ConfigMap
    metadata:
      name: two
";
        assert_eq!(manifest_count(source).expect("manifest count"), 2);
    }

    #[test]
    fn rejects_non_kubernetes_documents() {
        let error =
            split_kubernetes_documents("apiVersion: v1\nmetadata: {}\n").expect_err("missing kind");
        assert!(matches!(error, DocumentError::InvalidObject { .. }));
        let error =
            split_kubernetes_documents("- one\n- two\n").expect_err("sequence is not an object");
        assert!(matches!(error, DocumentError::InvalidObject { .. }));
    }
}
