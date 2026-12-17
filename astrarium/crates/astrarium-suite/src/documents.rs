//! Splitting rendered YAML into Kubernetes objects.
//!
//! Renderers and the Argo CD installer both need to validate that a stream of
//! YAML documents contains real Kubernetes objects instead of arbitrary YAML.
//! The parsing lives here so that callers share one definition of a valid
//! document without depending on a renderer.

use serde_json::Value;
use thiserror::Error;
use yaml_serde::{Deserializer, Error as YamlError};

/// An error while parsing rendered Kubernetes manifests.
#[derive(Debug, Error)]
#[must_use]
pub enum DocumentError {
    /// A document is not valid YAML.
    #[error("invalid rendered YAML: {0}")]
    Yaml(#[from] YamlError),
    /// A document is not a Kubernetes object.
    #[error("invalid rendered output: {message}")]
    InvalidObject {
        /// The problem.
        message: String,
    },
}

impl DocumentError {
    fn object(message: impl Into<String>) -> Self {
        let message: String = message.into();
        Self::InvalidObject { message }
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
pub fn split_kubernetes_documents(source: &str) -> Result<Vec<Value>, DocumentError> {
    use serde::Deserialize;

    let mut documents = Vec::new();
    for document in Deserializer::from_str(source) {
        let value = Value::deserialize(document)?;
        collect_documents(value, &mut documents)?;
    }
    Ok(documents)
}

fn collect_documents(value: Value, documents: &mut Vec<Value>) -> Result<(), DocumentError> {
    match value {
        Value::Null => Ok(()),
        Value::Object(object) => {
            let kind = object.get("kind").and_then(Value::as_str).ok_or_else(|| {
                DocumentError::object("a Kubernetes object needs a string `kind`")
            })?;
            let api_version = object
                .get("apiVersion")
                .and_then(Value::as_str)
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
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        DocumentError::object("a List document needs an array `items`")
                    })?;
                for item in items {
                    collect_documents(item.clone(), documents)?;
                }
            } else {
                documents.push(Value::Object(object));
            }
            Ok(())
        }
        other => Err(DocumentError::object(format!(
            "expected a Kubernetes object mapping, found {}",
            json_type(&other)
        ))),
    }
}

/// Returns a human-readable JSON type name.
#[must_use]
pub const fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a sequence",
        Value::Object(_) => "a mapping",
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
