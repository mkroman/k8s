//! YAML paths, resolved node types, and concrete node data.

use std::fmt::{Display, Formatter, Result as FmtResult};

use crate::edit::Span;

use super::document::YamlDocument;
use super::error::YamlError;

/// A YAML mapping path made of literal key segments.
///
/// Segments are never split on dots; keys such as `vector.e2e.curlImage` or
/// `artifacthub.io/images` remain single literal segments.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct YamlPath {
    segments: Vec<String>,
}

impl YamlPath {
    /// Builds a mapping path from literal segment strings.
    #[must_use]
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

    pub(super) fn prefix(&self, length: usize) -> String {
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

/// A scalar value located at a literal mapping path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScalarEntry {
    /// Literal mapping path of the scalar.
    pub path: YamlPath,
    /// Resolved scalar node.
    pub scalar: ScalarNode,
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
    pub(crate) lines: Vec<BlockLine>,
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
