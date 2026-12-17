//! Fail-closed lossless YAML location and scalar editing.
//!
//! This module intentionally does not reserialize YAML. It uses the
//! [`yaml_edit`] lossless concrete-syntax tree as the parser and wraps it in a
//! small document abstraction with byte spans, scalar styles, and block-scalar
//! inner offset mapping. Callers replace exact scalar value spans while
//! preserving comments, quotes, block-scalar indentation, line endings, and
//! ordering. Unsupported or ambiguous YAML shapes fail closed.
//!
//! `yaml_edit` limitations handled here:
//! - duplicate keys are not rejected by parsing, so the standard validator is
//!   run and duplicate-key errors are treated as parse failures;
//! - anchors, aliases, and merge keys are indexed from the syntax tree so only
//!   ambiguous targets fail closed;
//! - `yaml_edit` exposes the decoded value of a block scalar but not a mapping
//!   from decoded offsets to source offsets, so a literal block scalar line map
//!   is built from its concrete range; explicit indentation indicators count
//!   from the enclosing mapping key or sequence dash column (including compact
//!   sequence mappings such as `- key: |2`); folded block scalars reject
//!   inner-span mapping;
//! - `yaml_edit::Document` rejects multiple documents and stream-level trivia
//!   such as comments before a leading `---` or comment-only files; single
//!   documents without stream-level trivia are accepted and round-trip
//!   losslessly. A completely empty stream parses as an explicit null node,
//!   which adapters reject as the wrong shape.

use std::fmt::{Display, Formatter, Result as FmtResult};

use thiserror::Error;

use crate::edit::{Span, SpanEdit};
use crate::validation::contains_expression;

mod parse;

/// A YAML mapping path made of literal key segments.
///
/// Segments are never split on dots; keys such as `vector.e2e.curlImage` or
/// `artifacthub.io/images` remain single literal segments.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct YamlPath {
    segments: Vec<String>,
}

impl YamlPath {
    /// Builds a mapping path from literal segment strings.
    pub fn new<I, S>(segments: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            segments: segments.into_iter().map(Into::into).collect(),
        }
    }

    /// Returns the literal path segments.
    #[must_use]
    pub fn segments(&self) -> &[String] {
        &self.segments
    }

    fn prefix(&self, length: usize) -> String {
        Self {
            segments: self.segments[..length].to_vec(),
        }
        .to_string()
    }
}

impl Display for YamlPath {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        if self.segments.is_empty() {
            return formatter.write_str("<root>");
        }
        let mut first = true;
        for segment in &self.segments {
            let simple = !segment.is_empty()
                && segment.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '_' | '-')
                });
            if simple {
                if !first {
                    formatter.write_str(".")?;
                }
                formatter.write_str(segment)?;
            } else if first {
                write!(formatter, "{segment:?}")?;
            } else {
                write!(formatter, "[{segment:?}]")?;
            }
            first = false;
        }
        Ok(())
    }
}

/// Scalar quoting style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarStyle {
    /// Unquoted plain scalar.
    Plain,
    /// Single-quoted scalar.
    SingleQuoted,
    /// Double-quoted scalar.
    DoubleQuoted,
}

/// Block scalar style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockScalarStyle {
    /// `|` literal block scalar.
    Literal,
    /// `>` folded block scalar.
    Folded,
}

/// Block scalar chomping indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chomping {
    /// Clip to a single trailing newline (default).
    Clip,
    /// Strip trailing newlines (`-`).
    Strip,
    /// Keep all trailing newlines (`+`).
    Keep,
}

/// Resolved concrete YAML mapping node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappingNode {
    /// Full mapping span.
    pub span: Span,
}

/// Resolved concrete YAML sequence node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceNode {
    /// Full sequence span.
    pub span: Span,
}

/// Resolved concrete scalar node with its style and exact spans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScalarNode {
    /// Decoded scalar value.
    pub value: String,
    /// Original scalar style.
    pub style: ScalarStyle,
    /// Full raw span including quotes.
    pub raw_span: Span,
    /// Span of the value content (inside quotes for quoted scalars).
    pub value_span: Span,
}

/// Resolved literal or folded block scalar node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockScalarNode {
    /// Literal or folded style.
    pub style: BlockScalarStyle,
    /// Chomping indicator.
    pub chomping: Chomping,
    /// Span of the header line (`|`, `>-`, etc.).
    pub header_span: Span,
    /// Span from the first content line to the last content line.
    pub content_span: Span,
    /// Full node span.
    pub span: Span,
    /// Decoded block scalar value with LF line breaks.
    pub value: String,
    lines: Vec<BlockLine>,
}

impl BlockScalarNode {
    /// Parses this block scalar's decoded value as a nested YAML document.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError`] if the decoded value is not valid supported YAML.
    pub fn parse_inner(&self) -> Result<YamlDocument<'_>, YamlError> {
        YamlDocument::parse(&self.value)
    }

    /// Maps a span in [`Self::value`] to a span in the outer document.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError::BlockScalar`] when the span crosses a line break
    /// or is outside the decoded value.
    pub fn map_inner_span(&self, inner: Span) -> Result<Span, YamlError> {
        if self.style != BlockScalarStyle::Literal {
            return Err(YamlError::BlockScalar {
                path: "<block scalar>".to_owned(),
                message: "inner span mapping requires a literal block scalar".to_owned(),
            });
        }
        if inner.start > inner.end {
            return Err(YamlError::BlockScalar {
                path: "<block scalar>".to_owned(),
                message: "inner span start is after end".to_owned(),
            });
        }
        let start = self.map_inner_offset(inner.start)?;
        let end = if inner.end == inner.start {
            start
        } else {
            self.map_inner_offset(inner.end)?
        };
        if inner.end > inner.start {
            let line = self
                .lines
                .iter()
                .find(|line| {
                    inner.start >= line.inner_start && inner.start < line.inner_start + line.len
                })
                .ok_or_else(|| YamlError::BlockScalar {
                    path: "<block scalar>".to_owned(),
                    message: "inner span does not start on a content line".to_owned(),
                })?;
            if inner.end > line.inner_start + line.len {
                return Err(YamlError::BlockScalar {
                    path: "<block scalar>".to_owned(),
                    message: "inner span crosses a block scalar line boundary".to_owned(),
                });
            }
        }
        Ok(Span::new(start, end))
    }

    /// Maps a byte offset in [`Self::value`] to a byte offset in the outer
    /// document.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError::BlockScalar`] when the offset is outside the
    /// decoded value or points at a decoded line break.
    pub fn map_inner_offset(&self, offset: usize) -> Result<usize, YamlError> {
        if offset > self.value.len() {
            return Err(YamlError::BlockScalar {
                path: "<block scalar>".to_owned(),
                message: format!("inner offset {offset} is out of bounds"),
            });
        }
        for line in &self.lines {
            let line_end = line.inner_start + line.len;
            if offset >= line.inner_start && offset <= line_end && !line.is_blank {
                return Ok(line.outer_start + (offset - line.inner_start));
            }
            if line.is_blank && offset == line.inner_start && line.len == 0 {
                return Ok(line.outer_start);
            }
        }
        Err(YamlError::BlockScalar {
            path: "<block scalar>".to_owned(),
            message: format!("inner offset {offset} points at a line break"),
        })
    }
}

/// A resolved concrete YAML node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedNode {
    /// Block mapping.
    Mapping(MappingNode),
    /// Block sequence.
    Sequence(SequenceNode),
    /// Plain or quoted scalar.
    Scalar(ScalarNode),
    /// Literal or folded block scalar.
    BlockScalar(BlockScalarNode),
    /// Empty/null node.
    Null {
        /// Node span.
        span: Span,
    },
    /// Flow-style collection, retained as an unsupported opaque node.
    Flow {
        /// Node span.
        span: Span,
    },
    /// YAML tagged value, retained as an unsupported opaque node.
    Tagged {
        /// Node span.
        span: Span,
    },
}

/// Errors raised by the lossless YAML locator.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[must_use]
pub enum YamlError {
    /// A concrete-syntax parse error.
    #[error("line {line}, column {column}: {message}")]
    Parse {
        /// 1-based line number.
        line: usize,
        /// 1-based column number.
        column: usize,
        /// Description of the invalid or unsupported syntax.
        message: String,
    },
    /// A mapping key was missing.
    #[error("path {path}: missing key {segment:?}")]
    MissingKey {
        /// Requested path.
        path: String,
        /// Missing segment.
        segment: String,
    },
    /// A node had the wrong shape for the requested operation.
    #[error("path {path}: expected {expected}, found {actual}")]
    UnexpectedType {
        /// Requested path.
        path: String,
        /// Expected shape.
        expected: &'static str,
        /// Actual shape.
        actual: &'static str,
    },
    /// Flow-style YAML is not supported for this operation.
    #[error("path {path}: flow-style YAML is unsupported here")]
    UnsupportedFlow {
        /// Requested path.
        path: String,
    },
    /// Anchors, aliases, or merge keys make the target ambiguous.
    #[error("path {path}: anchors, aliases, or merge keys are unsupported here ({detail})")]
    AmbiguousYaml {
        /// Requested path.
        path: String,
        /// Description of the ambiguous construct.
        detail: String,
    },
    /// A scalar replacement was not safe or lost the existing style.
    #[error("path {path}: {message}")]
    Scalar {
        /// Requested path or scalar locator.
        path: String,
        /// Why the replacement was rejected.
        message: String,
    },
    /// A block scalar span could not be mapped.
    #[error("path {path}: {message}")]
    BlockScalar {
        /// Requested path or block locator.
        path: String,
        /// Why the mapping failed.
        message: String,
    },
    /// A post-edit scalar value did not match the expected value.
    #[error("path {path}: expected scalar value {expected:?}, found {actual:?}")]
    ValueMismatch {
        /// Requested path.
        path: String,
        /// Expected decoded scalar value.
        expected: String,
        /// Actual decoded scalar value.
        actual: String,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct Node {
    pub(crate) kind: NodeKind,
    pub(crate) span: Span,
    pub(crate) anchor: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum NodeKind {
    Mapping(Mapping),
    Sequence(Sequence),
    Scalar(ScalarData),
    BlockScalar(BlockScalarData),
    Flow,
    Null,
    Alias,
    Tagged,
}

#[derive(Debug, Clone)]
pub(crate) struct Mapping {
    pub(crate) entries: Vec<Entry>,
    pub(crate) has_merge: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub(crate) key: String,
    pub(crate) key_span: Span,
    pub(crate) value: Node,
    pub(crate) merge: bool,
}

impl Mapping {
    pub(crate) fn entry(&self, key: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.key == key)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Sequence {
    pub(crate) items: Vec<Node>,
}

#[derive(Debug, Clone)]
pub(crate) struct ScalarData {
    pub(crate) value: String,
    pub(crate) style: ScalarStyle,
    pub(crate) raw_span: Span,
    pub(crate) value_span: Span,
}

#[derive(Debug, Clone)]
pub(crate) struct BlockScalarData {
    pub(crate) style: BlockScalarStyle,
    pub(crate) chomping: Chomping,
    pub(crate) header_span: Span,
    pub(crate) content_span: Span,
    pub(crate) value: String,
    pub(crate) lines: Vec<BlockLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BlockLine {
    pub(crate) inner_start: usize,
    pub(crate) outer_start: usize,
    pub(crate) len: usize,
    pub(crate) is_blank: bool,
}

/// A parsed YAML source document with lossless spans.
#[derive(Debug, Clone)]
pub struct YamlDocument<'a> {
    source: &'a str,
    pub(crate) root: Node,
}

impl<'a> YamlDocument<'a> {
    /// Parses a supported concrete-syntax YAML document.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError`] for invalid YAML, duplicate keys, or unsupported
    /// concrete syntax that the locator cannot safely edit.
    pub fn parse(source: &'a str) -> Result<Self, YamlError> {
        let root = parse::parse_document(source)?;
        Ok(Self { source, root })
    }

    /// Returns the original source.
    #[must_use]
    pub const fn source(&self) -> &'a str {
        self.source
    }

    /// Returns the parsed concrete node tree for crate-internal adapters.
    #[must_use]
    pub(crate) const fn root_node(&self) -> &Node {
        &self.root
    }

    /// Resolves a mapping path to exactly one concrete node.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError`] when a key is missing, the path enters a
    /// non-mapping node, or anchors/aliases/merge keys make it ambiguous.
    pub fn locate(&self, path: &YamlPath) -> Result<ResolvedNode, YamlError> {
        let node = self.resolve_raw(path)?;
        Ok(match &node.kind {
            NodeKind::Mapping(mapping) => ResolvedNode::Mapping(MappingNode {
                span: mapping_span(mapping, node.span),
            }),
            NodeKind::Sequence(sequence) => ResolvedNode::Sequence(SequenceNode {
                span: sequence_span(sequence, node.span),
            }),
            NodeKind::Scalar(scalar) => ResolvedNode::Scalar(ScalarNode {
                value: scalar.value.clone(),
                style: scalar.style,
                raw_span: scalar.raw_span,
                value_span: scalar.value_span,
            }),
            NodeKind::BlockScalar(block) => ResolvedNode::BlockScalar(BlockScalarNode {
                style: block.style,
                chomping: block.chomping,
                header_span: block.header_span,
                content_span: block.content_span,
                span: node.span,
                value: block.value.clone(),
                lines: block.lines.clone(),
            }),
            NodeKind::Flow => ResolvedNode::Flow { span: node.span },
            NodeKind::Null => ResolvedNode::Null { span: node.span },
            NodeKind::Tagged => ResolvedNode::Tagged { span: node.span },
            NodeKind::Alias => {
                return Err(YamlError::AmbiguousYaml {
                    path: path.to_string(),
                    detail: "target is an alias".to_owned(),
                });
            }
        })
    }

    /// Resolves a mapping path to a plain or quoted scalar.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError`] when the path does not resolve uniquely to a
    /// single-line scalar or its value contains a template expression.
    pub fn scalar_at(&self, path: &YamlPath) -> Result<ScalarNode, YamlError> {
        let resolved = self.locate(path)?;
        match resolved {
            ResolvedNode::Scalar(scalar) => {
                if contains_expression(&scalar.value) {
                    return Err(YamlError::Scalar {
                        path: path.to_string(),
                        message: "scalar contains a template or expression value".to_owned(),
                    });
                }
                Ok(scalar)
            }
            ResolvedNode::BlockScalar(_) => Err(YamlError::UnexpectedType {
                path: path.to_string(),
                expected: "plain or quoted scalar",
                actual: "block scalar",
            }),
            other => Err(unexpected_from_resolved(
                path,
                "plain or quoted scalar",
                &other,
            )),
        }
    }

    /// Resolves a mapping path to a block scalar.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError`] when the path does not resolve uniquely to a
    /// block scalar.
    pub fn block_scalar_at(&self, path: &YamlPath) -> Result<BlockScalarNode, YamlError> {
        let resolved = self.locate(path)?;
        match resolved {
            ResolvedNode::BlockScalar(block) => Ok(block),
            other => Err(unexpected_from_resolved(path, "block scalar", &other)),
        }
    }

    /// Resolves a mapping path to a mapping node.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError`] when the path does not resolve uniquely to a
    /// mapping.
    pub fn mapping_at(&self, path: &YamlPath) -> Result<MappingNode, YamlError> {
        let resolved = self.locate(path)?;
        match resolved {
            ResolvedNode::Mapping(mapping) => Ok(mapping),
            other => Err(unexpected_from_resolved(path, "mapping", &other)),
        }
    }

    /// Resolves a mapping path to a sequence node.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError`] when the path does not resolve uniquely to a
    /// sequence.
    pub fn sequence_at(&self, path: &YamlPath) -> Result<SequenceNode, YamlError> {
        let resolved = self.locate(path)?;
        match resolved {
            ResolvedNode::Sequence(sequence) => Ok(sequence),
            other => Err(unexpected_from_resolved(path, "sequence", &other)),
        }
    }

    /// Builds a span edit replacing a scalar value while preserving its style.
    ///
    /// For quoted scalars only the inner value span changes, so the original
    /// quote characters remain. Plain scalars are rejected if the new value
    /// would not remain a safe single-line plain scalar.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError::Scalar`] when the value contains an expression,
    /// a newline, or cannot be represented safely in the existing style.
    pub fn replace_scalar_edit(
        &self,
        path: &YamlPath,
        scalar: &ScalarNode,
        new_value: &str,
    ) -> Result<SpanEdit, YamlError> {
        let replacement =
            encode_scalar(scalar.style, new_value).map_err(|message| YamlError::Scalar {
                path: path.to_string(),
                message,
            })?;
        Ok(SpanEdit::new(scalar.value_span, replacement))
    }

    /// Verifies that a path resolves to a scalar with the expected decoded
    /// value.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError`] on parse/path errors or
    /// [`YamlError::ValueMismatch`].
    pub fn verify_scalar_value(&self, path: &YamlPath, expected: &str) -> Result<(), YamlError> {
        let scalar = self.scalar_at(path)?;
        if scalar.value == expected {
            Ok(())
        } else {
            Err(YamlError::ValueMismatch {
                path: path.to_string(),
                expected: expected.to_owned(),
                actual: scalar.value,
            })
        }
    }

    /// Returns every plain or quoted scalar reachable through block mappings.
    ///
    /// Traversal starts at the document root and follows unanchored block
    /// mappings in document order. Nodes that cannot be interpreted uniquely
    /// without resolving YAML references are skipped: sequences, flow
    /// collections, block scalars, aliases, tagged and null nodes, anchored
    /// nodes, and mappings or entries using merge keys (`<<`). Returned paths
    /// contain literal mapping keys; scalar values are returned verbatim,
    /// including any template expressions.
    #[must_use]
    pub fn scalar_entries(&self) -> Vec<(YamlPath, ScalarNode)> {
        let mut entries = Vec::new();
        let mut path = Vec::new();
        collect_scalar_entries(&self.root, &mut path, &mut entries);
        entries
    }

    pub(crate) fn resolve_raw(&self, path: &YamlPath) -> Result<&Node, YamlError> {
        let mut current = &self.root;
        for (index, segment) in path.segments.iter().enumerate() {
            check_node_anchor(path, path.prefix(index), current)?;
            match &current.kind {
                NodeKind::Mapping(mapping) => {
                    if mapping.has_merge {
                        return Err(YamlError::AmbiguousYaml {
                            path: path.to_string(),
                            detail: "merge key << in mapping".to_owned(),
                        });
                    }
                    let entry = mapping
                        .entry(segment)
                        .ok_or_else(|| YamlError::MissingKey {
                            path: path.to_string(),
                            segment: segment.clone(),
                        })?;
                    if entry.merge {
                        return Err(YamlError::AmbiguousYaml {
                            path: path.to_string(),
                            detail: "merge key <<".to_owned(),
                        });
                    }
                    current = &entry.value;
                }
                NodeKind::Flow => {
                    return Err(YamlError::UnsupportedFlow {
                        path: path.prefix(index + 1),
                    });
                }
                NodeKind::Alias => {
                    return Err(YamlError::AmbiguousYaml {
                        path: path.prefix(index),
                        detail: "alias traversal".to_owned(),
                    });
                }
                other => {
                    return Err(YamlError::UnexpectedType {
                        path: path.prefix(index),
                        expected: "mapping",
                        actual: node_kind_name(other),
                    });
                }
            }
        }
        check_node_anchor(path, path.to_string(), current)?;
        match &current.kind {
            NodeKind::Mapping(mapping) if mapping.has_merge => Err(YamlError::AmbiguousYaml {
                path: path.to_string(),
                detail: "merge key << in target mapping".to_owned(),
            }),
            NodeKind::Alias => Err(YamlError::AmbiguousYaml {
                path: path.to_string(),
                detail: "target is an alias".to_owned(),
            }),
            _ => Ok(current),
        }
    }
}

/// Parses then verifies a scalar value at a mapping path.
///
/// This is a convenience post-edit reparse helper for adapters and tests.
///
/// # Errors
///
/// Returns [`YamlError`] if parsing fails or the scalar value differs.
pub fn verify_scalar(source: &str, path: &YamlPath, expected: &str) -> Result<(), YamlError> {
    let document = YamlDocument::parse(source)?;
    document.verify_scalar_value(path, expected)
}

fn collect_scalar_entries(
    node: &Node,
    path: &mut Vec<String>,
    entries: &mut Vec<(YamlPath, ScalarNode)>,
) {
    if node.anchor.is_some() {
        return;
    }
    match &node.kind {
        NodeKind::Mapping(mapping) if !mapping.has_merge => {
            for entry in &mapping.entries {
                if entry.merge {
                    continue;
                }
                path.push(entry.key.clone());
                collect_scalar_entries(&entry.value, path, entries);
                path.pop();
            }
        }
        NodeKind::Scalar(scalar) => entries.push((
            YamlPath::new(path.iter().cloned()),
            ScalarNode {
                value: scalar.value.clone(),
                style: scalar.style,
                raw_span: scalar.raw_span,
                value_span: scalar.value_span,
            },
        )),
        _ => {}
    }
}

fn check_node_anchor(path: &YamlPath, locator: impl Display, node: &Node) -> Result<(), YamlError> {
    if let Some(anchor) = &node.anchor {
        return Err(YamlError::AmbiguousYaml {
            path: locator.to_string(),
            detail: format!("anchored node &{anchor} at {path}"),
        });
    }
    Ok(())
}

fn mapping_span(mapping: &Mapping, span: Span) -> Span {
    if mapping.entries.is_empty() {
        span
    } else {
        let start = mapping
            .entries
            .iter()
            .map(|entry| entry.key_span.start)
            .min()
            .unwrap_or(span.start);
        let end = mapping
            .entries
            .iter()
            .map(|entry| entry.value.span.end.max(entry.key_span.end))
            .max()
            .unwrap_or(span.end);
        Span::new(start.min(span.start), end.max(span.end))
    }
}

fn sequence_span(sequence: &Sequence, span: Span) -> Span {
    if sequence.items.is_empty() {
        span
    } else {
        let start = sequence
            .items
            .iter()
            .map(|item| item.span.start)
            .min()
            .unwrap_or(span.start);
        let end = sequence
            .items
            .iter()
            .map(|item| item.span.end)
            .max()
            .unwrap_or(span.end);
        Span::new(start.min(span.start), end.max(span.end))
    }
}

const fn node_kind_name(kind: &NodeKind) -> &'static str {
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

fn unexpected_from_resolved(
    path: &YamlPath,
    expected: &'static str,
    resolved: &ResolvedNode,
) -> YamlError {
    let actual = match resolved {
        ResolvedNode::Mapping(_) => "mapping",
        ResolvedNode::Sequence(_) => "sequence",
        ResolvedNode::Scalar(_) => "scalar",
        ResolvedNode::BlockScalar(_) => "block scalar",
        ResolvedNode::Null { .. } => "null",
        ResolvedNode::Flow { .. } => "flow-style collection",
        ResolvedNode::Tagged { .. } => "tagged node",
    };
    if matches!(resolved, ResolvedNode::Flow { .. }) {
        YamlError::UnsupportedFlow {
            path: path.to_string(),
        }
    } else {
        YamlError::UnexpectedType {
            path: path.to_string(),
            expected,
            actual,
        }
    }
}

fn encode_scalar(style: ScalarStyle, new_value: &str) -> Result<String, String> {
    if contains_expression(new_value) {
        return Err("replacement contains a template or expression value".to_owned());
    }
    if new_value.contains(['\n', '\r']) {
        return Err("replacement must be a single line".to_owned());
    }
    match style {
        ScalarStyle::Plain => {
            validate_plain_value(new_value)?;
            Ok(new_value.to_owned())
        }
        ScalarStyle::SingleQuoted => Ok(new_value.replace('\'', "''")),
        ScalarStyle::DoubleQuoted => Ok(encode_double_quoted(new_value)),
    }
}

fn validate_plain_value(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("replacement cannot be empty in a plain scalar".to_owned());
    }
    if value.trim() != value {
        return Err("replacement has leading or trailing whitespace".to_owned());
    }
    if value.chars().any(|character| {
        character.is_control()
            || matches!(
                character,
                '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}'
            )
    }) {
        return Err("replacement contains a control character or YAML line break".to_owned());
    }
    let bytes = value.as_bytes();
    let first = bytes[0];
    if matches!(
        first,
        b'!' | b'&'
            | b'*'
            | b'{'
            | b'}'
            | b'['
            | b']'
            | b','
            | b'#'
            | b'|'
            | b'>'
            | b'\''
            | b'"'
            | b'%'
            | b'@'
            | b'`'
    ) {
        return Err("replacement must start with a safe plain-scalar character".to_owned());
    }
    if matches!(first, b'-' | b'?' | b':') && (bytes.len() == 1 || matches!(bytes[1], b' ' | b'\t'))
    {
        return Err("replacement starts with a YAML indicator".to_owned());
    }
    if value.starts_with("---") || value.starts_with("...") {
        return Err("replacement starts with a YAML document marker".to_owned());
    }
    let mut previous = None;
    let mut characters = value.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            ':' if characters.peek().is_none_or(|next| next.is_whitespace()) => {
                return Err(
                    "replacement contains ':' followed by whitespace or the end of the scalar"
                        .to_owned(),
                );
            }
            '#' if previous.is_none_or(char::is_whitespace) => {
                return Err("replacement contains a '#' comment starter".to_owned());
            }
            _ => {}
        }
        previous = Some(character);
    }

    // A candidate can satisfy the character rules above and still be parsed
    // as a different node, so require it to reparse as the exact same plain
    // scalar value in mapping-value context.
    let probe = format!("key: {value}\n");
    let root = parse::parse_document(&probe)
        .map_err(|error| format!("replacement is not valid plain YAML: {error}"))?;
    let NodeKind::Mapping(mapping) = &root.kind else {
        return Err("replacement does not parse as a plain scalar value".to_owned());
    };
    let Some(entry) = mapping.entry("key") else {
        return Err("replacement does not parse as a plain scalar value".to_owned());
    };
    match &entry.value.kind {
        NodeKind::Scalar(data) if data.style == ScalarStyle::Plain && data.value == value => Ok(()),
        _ => Err("replacement does not reparse as the same plain scalar value".to_owned()),
    }
}

fn encode_double_quoted(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => encoded.push_str("\\\\"),
            '"' => encoded.push_str("\\\""),
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            other if other.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(encoded, "\\u{:04x}", u32::from(other));
            }
            other => encoded.push(other),
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::{
        BlockScalarNode, BlockScalarStyle, Chomping, NodeKind, ResolvedNode, ScalarStyle,
        YamlDocument, YamlError, YamlPath, verify_scalar,
    };
    use crate::edit::{EditSet, Span, SpanEdit};

    fn path(segments: &[&str]) -> YamlPath {
        YamlPath::new(segments.iter().copied())
    }

    #[test]
    fn locates_nested_literal_keys_with_dots_and_slashes() {
        let source = "\
metadata:
  annotations:
    artifacthub.io/images: |
      - name: app
        image: ghcr.io/org/app:v1.0.0
  # a comment that must survive
  labels:
    app.kubernetes.io/name: demo
";
        let document = YamlDocument::parse(source).expect("parse");
        let scalar = document
            .scalar_at(&path(&["metadata", "labels", "app.kubernetes.io/name"]))
            .expect("scalar");
        assert_eq!(scalar.value, "demo");
        let block = document
            .block_scalar_at(&path(&["metadata", "annotations", "artifacthub.io/images"]))
            .expect("block");
        assert_eq!(block.style, BlockScalarStyle::Literal);
        assert_eq!(block.chomping, Chomping::Clip);
        assert!(block.value.contains("image: ghcr.io/org/app:v1.0.0"));
    }

    #[test]
    fn replaces_scalars_preserving_quotes_and_comments() {
        let source = "a: plain # keep\nb: 'single'\nc: \"double\"\n";
        let document = YamlDocument::parse(source).expect("parse");
        for (expected_style, key, value, expected) in [
            (
                ScalarStyle::Plain,
                "a",
                "next",
                "a: next # keep\nb: 'single'\nc: \"double\"\n",
            ),
            (
                ScalarStyle::SingleQuoted,
                "b",
                "it's",
                "a: plain # keep\nb: 'it''s'\nc: \"double\"\n",
            ),
            (
                ScalarStyle::DoubleQuoted,
                "c",
                "x\"y",
                "a: plain # keep\nb: 'single'\nc: \"x\\\"y\"\n",
            ),
        ] {
            let p = path(&[key]);
            let scalar = document.scalar_at(&p).expect("scalar");
            assert_eq!(scalar.style, expected_style);
            let edit = document
                .replace_scalar_edit(&p, &scalar, value)
                .expect("edit");
            let edits = EditSet::new(source, [edit]).expect("set");
            assert_eq!(edits.apply_verified().expect("apply"), expected);
        }
    }

    #[test]
    fn preserves_crlf_and_final_newline() {
        let source = "image:\r\n  tag: \"1.2.3\" # trailing\r\nsha: abc\r\n";
        let document = YamlDocument::parse(source).expect("parse");
        let p = path(&["image", "tag"]);
        let scalar = document.scalar_at(&p).expect("scalar");
        let edit = document
            .replace_scalar_edit(&p, &scalar, "1.2.4")
            .expect("edit");
        let edited = EditSet::new(source, [edit])
            .expect("set")
            .apply_verified()
            .expect("apply");
        assert_eq!(
            edited,
            "image:\r\n  tag: \"1.2.4\" # trailing\r\nsha: abc\r\n"
        );
        verify_scalar(&edited, &p, "1.2.4").expect("reparse verification");
    }

    #[test]
    fn edits_inside_literal_block_scalar_preserving_indent_and_comment() {
        let source = "\
annotations:
  artifacthub.io/images: |-
    # keep this comment
    - name: app
      image: ghcr.io/org/app:v1.0.0 # inline
";
        let document = YamlDocument::parse(source).expect("parse");
        let block_path = path(&["annotations", "artifacthub.io/images"]);
        let block = document.block_scalar_at(&block_path).expect("block");
        let inner = block.parse_inner().expect("inner");
        // Locate the image scalar by walking the inner sequence through the
        // public block span mapping.
        let root = inner.root_node();
        let NodeKind::Sequence(sequence) = &root.kind else {
            panic!("inner root sequence");
        };
        let NodeKind::Mapping(entry_map) = &sequence.items[0].kind else {
            panic!("entry mapping");
        };
        let image_value = &entry_map.entry("image").expect("image").value;
        let NodeKind::Scalar(scalar_data) = &image_value.kind else {
            panic!("image scalar");
        };
        let scalar = super::ScalarNode {
            value: scalar_data.value.clone(),
            style: scalar_data.style,
            raw_span: scalar_data.raw_span,
            value_span: scalar_data.value_span,
        };
        let inner_edit = inner
            .replace_scalar_edit(&path(&["image"]), &scalar, "ghcr.io/org/app:v1.1.0")
            .expect("inner edit");
        let outer_span = block.map_inner_span(inner_edit.span).expect("map span");
        let edit = SpanEdit::new(outer_span, inner_edit.replacement);
        let edited = EditSet::new(source, [edit])
            .expect("set")
            .apply_verified()
            .expect("apply");
        assert_eq!(
            edited,
            "\
annotations:
  artifacthub.io/images: |-
    # keep this comment
    - name: app
      image: ghcr.io/org/app:v1.1.0 # inline
"
        );
    }

    #[test]
    fn rejects_missing_duplicate_and_ambiguous_shapes() {
        let duplicate = "a: 1\na: 2\n";
        assert!(YamlDocument::parse(duplicate).is_err());

        let document = YamlDocument::parse("a:\n  b: 1\n").expect("parse");
        assert!(matches!(
            document.locate(&path(&["a", "missing"])),
            Err(YamlError::MissingKey { .. })
        ));
        assert!(matches!(
            document.scalar_at(&path(&["a"])),
            Err(YamlError::UnexpectedType { .. })
        ));

        let flow = YamlDocument::parse("a: {b: 1}\n").expect("parse");
        assert!(matches!(
            flow.scalar_at(&path(&["a", "b"])),
            Err(YamlError::UnsupportedFlow { .. })
        ));

        let anchored = YamlDocument::parse("a: &x 1\nb: *x\n").expect("parse");
        assert!(matches!(
            anchored.scalar_at(&path(&["a"])),
            Err(YamlError::AmbiguousYaml { .. })
        ));
        assert!(matches!(
            anchored.scalar_at(&path(&["b"])),
            Err(YamlError::AmbiguousYaml { .. })
        ));

        let merge = "base: &b\n  x: 1\nuse:\n  <<: *b\n  y: 2\n";
        let merged = YamlDocument::parse(merge).expect("parse");
        assert!(matches!(
            merged.scalar_at(&path(&["use", "y"])),
            Err(YamlError::AmbiguousYaml { .. })
        ));

        let folded = YamlDocument::parse("a: >\n  folded text\n").expect("parse");
        assert!(matches!(
            folded.block_scalar_at(&path(&["a"])).expect("block").style,
            BlockScalarStyle::Folded
        ));
    }

    #[test]
    fn scalar_entries_walk_block_mappings_and_skip_ambiguous_shapes() {
        let source = "\
a:
  b: value
flow: {x: y}
sequence:
  - nested: z
anchored: &a anchored
alias: *a
merged:
  <<: *a
";
        let document = YamlDocument::parse(source).expect("parse");
        let entries = document.scalar_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0.segments(), ["a", "b"]);
        assert_eq!(entries[0].1.value, "value");
    }

    #[test]
    fn rejects_edit_overlaps_and_out_of_bounds_spans() {
        let source = "abc";
        assert!(
            EditSet::new(
                source,
                [
                    SpanEdit::new(Span::new(0, 2), "x"),
                    SpanEdit::new(Span::new(1, 3), "y")
                ]
            )
            .is_err()
        );
        assert!(EditSet::new(source, [SpanEdit::new(Span::new(0, 4), "x")]).is_err());
        let edits = EditSet::new(source, [SpanEdit::new(Span::new(1, 2), "B")]).expect("edits");
        assert_eq!(edits.apply_verified().expect("apply"), "aBc");
        assert!(edits.verify_only_spans_changed("aBx").is_err());
        assert!(edits.verify_only_spans_changed("aBc!").is_err());
    }

    #[test]
    fn resolved_scalar_expression_and_block_style_are_typed() {
        let document = YamlDocument::parse("a: '${TAG}'\nblock: |\n  line\n").expect("parse");
        assert!(matches!(
            document.scalar_at(&path(&["a"])),
            Err(YamlError::Scalar { .. })
        ));
        let ResolvedNode::BlockScalar(block) = document.locate(&path(&["block"])).expect("block")
        else {
            panic!("block scalar expected");
        };
        assert_eq!(block.value, "line\n");
    }

    #[test]
    fn rejects_plain_replacements_that_are_invalid_or_reparse_differently() {
        let source = "a: plain\n";
        let document = YamlDocument::parse(source).expect("parse");
        let scalar = document.scalar_at(&path(&["a"])).expect("scalar");
        for candidate in [
            "foo:",
            "foo\u{2028}bar",
            "foo\u{2029}bar",
            "foo: bar",
            "foo #bar",
            "foo\nbar",
            "---",
            "...",
        ] {
            let error = document
                .replace_scalar_edit(&path(&["a"]), &scalar, candidate)
                .expect_err("unsafe plain candidate rejected");
            assert!(
                format!("{error}").contains("path a"),
                "{candidate:?}: {error}"
            );
        }

        let edit = document
            .replace_scalar_edit(&path(&["a"]), &scalar, "ghcr.io/org/app:v1.2.3")
            .expect("valid plain replacement");
        let edited = EditSet::new(source, [edit])
            .expect("set")
            .apply_verified()
            .expect("apply");
        verify_scalar(&edited, &path(&["a"]), "ghcr.io/org/app:v1.2.3")
            .expect("reparse verification");
    }

    #[test]
    fn edits_compact_sequence_mapping_block_scalar_with_explicit_indent() {
        let mapping_source = "a: |2\n  text\n";
        let mapping_document = YamlDocument::parse(mapping_source).expect("parse mapping");
        let mapping_block = mapping_document
            .block_scalar_at(&path(&["a"]))
            .expect("explicit indent mapping block");
        assert_eq!(mapping_block.value, "text\n");

        let source = "\
items:
  - key: |2
      value: ghcr.io/org/app:v1.0.0 # keep
";
        let document = YamlDocument::parse(source).expect("parse");
        let root = document.root_node();
        let NodeKind::Mapping(root_mapping) = &root.kind else {
            panic!("root mapping");
        };
        let items = &root_mapping.entry("items").expect("items").value;
        let NodeKind::Sequence(sequence) = &items.kind else {
            panic!("items sequence");
        };
        let item = &sequence.items[0];
        let NodeKind::Mapping(item_mapping) = &item.kind else {
            panic!("compact sequence mapping");
        };
        let block_value = &item_mapping.entry("key").expect("key").value;
        let NodeKind::BlockScalar(block) = &block_value.kind else {
            panic!("block scalar");
        };
        assert_eq!(block.style, BlockScalarStyle::Literal);
        assert_eq!(block.value, "value: ghcr.io/org/app:v1.0.0 # keep\n");
        let block_node = BlockScalarNode {
            style: block.style,
            chomping: block.chomping,
            header_span: block.header_span,
            content_span: block.content_span,
            span: block_value.span,
            value: block.value.clone(),
            lines: block.lines.clone(),
        };
        let inner = block_node.parse_inner().expect("inner");
        let inner_path = path(&["value"]);
        let scalar = inner.scalar_at(&inner_path).expect("inner scalar");
        let inner_edit = inner
            .replace_scalar_edit(&inner_path, &scalar, "ghcr.io/org/app:v1.1.0")
            .expect("inner edit");
        let outer_span = block_node
            .map_inner_span(inner_edit.span)
            .expect("map span");
        let edited = EditSet::new(source, [SpanEdit::new(outer_span, inner_edit.replacement)])
            .expect("set")
            .apply_verified()
            .expect("apply");
        assert_eq!(
            edited,
            "\
items:
  - key: |2
      value: ghcr.io/org/app:v1.1.0 # keep
"
        );
    }

    #[test]
    fn rejects_multi_document_and_stream_level_comment_documents() {
        assert!(YamlDocument::parse("a: 1\n---\nb: 2\n").is_err());
        assert!(YamlDocument::parse("# stream comment\n---\na: 1\n").is_err());
        assert!(YamlDocument::parse("# only a comment\n").is_err());

        let empty = YamlDocument::parse("").expect("empty stream parses as null");
        assert!(matches!(
            empty.scalar_at(&path(&["a"])),
            Err(YamlError::UnexpectedType { .. })
        ));
        assert!(empty.block_scalar_at(&path(&["a"])).is_err());
    }
}
