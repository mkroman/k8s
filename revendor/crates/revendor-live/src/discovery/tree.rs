//! Safe crate-internal access to parsed YAML node shapes.

use crate::validation;
use crate::yaml::{Mapping, Node, NodeKind, Sequence};

/// Returns an unanchored block mapping without merge keys.
pub(super) const fn mapping(node: &Node) -> Option<&Mapping> {
    if node.anchor.is_some() {
        return None;
    }
    match &node.kind {
        NodeKind::Mapping(mapping) if !mapping.has_merge => Some(mapping),
        _ => None,
    }
}

/// Returns an ordinary mapping entry value, skipping merge keys.
pub(super) fn mapping_entry<'a>(mapping: &'a Mapping, key: &str) -> Option<&'a Node> {
    mapping
        .entry(key)
        .filter(|entry| !entry.merge)
        .map(|entry| &entry.value)
}

/// Returns an unanchored block sequence.
pub(super) const fn sequence(node: &Node) -> Option<&Sequence> {
    if node.anchor.is_some() {
        return None;
    }
    match &node.kind {
        NodeKind::Sequence(sequence) => Some(sequence),
        _ => None,
    }
}

/// Returns the decoded value of an unanchored literal scalar without
/// template expressions.
pub(super) fn literal_scalar(node: &Node) -> Option<&str> {
    if node.anchor.is_some() {
        return None;
    }
    match &node.kind {
        NodeKind::Scalar(data) if !validation::contains_expression(&data.value) => {
            Some(&data.value)
        }
        _ => None,
    }
}
