//! YAML shape validation and scalar edit helpers shared by live adapters.

use std::fmt::Display;

use crate::edit::SpanEdit;
use crate::error::LiveError;
use crate::validation;
use crate::yaml::{Mapping, Node, NodeKind, ScalarNode, Sequence, YamlDocument, YamlPath};

pub(crate) fn parse_yaml<'a>(
    file: &str,
    locator: &str,
    source: &'a str,
) -> Result<YamlDocument<'a>, LiveError> {
    YamlDocument::parse(source).map_err(|error| {
        LiveError::new(
            file,
            locator,
            "valid supported YAML without duplicate keys or ambiguous constructs",
            error.to_string(),
        )
    })
}

pub(crate) fn expect_mapping<'a>(
    node: &'a Node,
    file: &str,
    locator: &str,
) -> Result<&'a Mapping, LiveError> {
    if let Some(anchor) = &node.anchor {
        return Err(LiveError::new(
            file,
            locator,
            "an unanchored mapping",
            format!("anchored node &{anchor}"),
        ));
    }
    match &node.kind {
        NodeKind::Mapping(mapping) => {
            if mapping.has_merge {
                return Err(LiveError::new(
                    file,
                    locator,
                    "a mapping without merge keys",
                    "mapping contains merge key <<",
                ));
            }
            Ok(mapping)
        }
        kind => Err(LiveError::new(
            file,
            locator,
            "mapping",
            node_kind_name(kind),
        )),
    }
}

pub(crate) fn expect_sequence<'a>(
    node: &'a Node,
    file: &str,
    locator: &str,
) -> Result<&'a Sequence, LiveError> {
    if let Some(anchor) = &node.anchor {
        return Err(LiveError::new(
            file,
            locator,
            "an unanchored sequence",
            format!("anchored node &{anchor}"),
        ));
    }
    match &node.kind {
        NodeKind::Sequence(sequence) => Ok(sequence),
        kind => Err(LiveError::new(
            file,
            locator,
            "sequence",
            node_kind_name(kind),
        )),
    }
}

pub(crate) fn child<'a>(
    node: &'a Node,
    file: &str,
    parent_locator: &str,
    child_locator: &str,
    key: &str,
) -> Result<&'a Node, LiveError> {
    let mapping = expect_mapping(node, file, parent_locator)?;
    if mapping.has_merge {
        return Err(LiveError::new(
            file,
            parent_locator,
            "mapping without merge keys",
            "mapping contains merge key <<",
        ));
    }
    let Some(entry) = mapping.entry(key) else {
        return Err(LiveError::new(
            file,
            child_locator,
            format!("mapping key {key:?}"),
            "missing",
        ));
    };
    if entry.merge {
        return Err(LiveError::new(
            file,
            child_locator,
            "ordinary mapping key",
            "merge key <<",
        ));
    }
    Ok(&entry.value)
}

pub(crate) fn scalar_from_node(
    node: &Node,
    file: &str,
    locator: &str,
) -> Result<ScalarNode, LiveError> {
    if let Some(anchor) = &node.anchor {
        return Err(LiveError::new(
            file,
            locator,
            "an unanchored plain or quoted scalar",
            format!("anchored node &{anchor}"),
        ));
    }
    match &node.kind {
        NodeKind::Scalar(data) => {
            if validation::contains_expression(&data.value) {
                return Err(LiveError::new(
                    file,
                    locator,
                    "a literal scalar without template/expression syntax",
                    format!("expression value {:?}", data.value),
                ));
            }
            Ok(ScalarNode {
                value: data.value.clone(),
                style: data.style,
                raw_span: data.raw_span,
                value_span: data.value_span,
            })
        }
        kind => Err(LiveError::new(
            file,
            locator,
            "plain or quoted scalar",
            node_kind_name(kind),
        )),
    }
}

pub(crate) const fn node_kind_name(kind: &NodeKind) -> &'static str {
    match kind {
        NodeKind::Mapping(_) => "mapping",
        NodeKind::Sequence(_) => "sequence",
        NodeKind::Scalar(_) => "scalar",
        NodeKind::BlockScalar(_) => "block scalar",
        NodeKind::Flow => "flow-style collection",
        NodeKind::Null => "null",
        NodeKind::Alias => "alias",
        NodeKind::Tagged => "tagged node",
    }
}

pub(crate) fn yaml_diagnostic(
    file: &str,
    locator: &str,
    expected: impl Into<String>,
    error: impl Display,
) -> LiveError {
    LiveError::new(file, locator, expected, error.to_string())
}

pub(crate) fn scalar_edit(
    document: &YamlDocument<'_>,
    file: &str,
    locator: &str,
    scalar: &ScalarNode,
    new_value: &str,
) -> Result<Option<SpanEdit>, LiveError> {
    if scalar.value == new_value {
        return Ok(None);
    }
    let path = YamlPath::new([locator]);
    document
        .replace_scalar_edit(&path, scalar, new_value)
        .map(Some)
        .map_err(|error| yaml_diagnostic(file, locator, "replaceable scalar value", error))
}
