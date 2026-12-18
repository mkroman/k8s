//! Concrete-syntax YAML parsing into the lossless node model.

use std::collections::HashSet;

use rowan::ast::AstNode;
use yaml_edit::validator::{Severity, Validator};
use yaml_edit::{
    Document, Lang, Scalar as EditScalar, ScalarStyle as EditScalarStyle, ScalarValue, SyntaxKind,
    YamlNode,
};

use crate::edit::Span;

use super::error::YamlError;
use super::model::{
    BlockLine, BlockScalarData, BlockScalarStyle, Chomping, Entry, Mapping, Node, NodeKind,
    ScalarData, ScalarStyle, Sequence,
};

pub(super) fn parse_document(source: &str) -> Result<Node, YamlError> {
    use std::str::FromStr;

    let document = Document::from_str(source).map_err(|error| map_parser_error(&error))?;
    for violation in Validator::new().validate(&document) {
        if violation.severity != Severity::Error {
            continue;
        }
        let (line, column) = violation
            .text_range
            .and_then(|range| usize::try_from(range.start).ok())
            .map_or((1, 1), |offset| {
                let location = yaml_edit::byte_offset_to_line_column(source, offset);
                (location.line, location.column)
            });
        return Err(YamlError::Parse {
            line,
            column,
            message: violation.message,
        });
    }
    let syntax = document.syntax();
    let Some(root_syntax) = syntax.children().find(|child| {
        matches!(
            child.kind(),
            SyntaxKind::MAPPING
                | SyntaxKind::SEQUENCE
                | SyntaxKind::SCALAR
                | SyntaxKind::ALIAS
                | SyntaxKind::TAGGED_NODE
        )
    }) else {
        return Ok(Node {
            kind: NodeKind::Null,
            span: Span::new(0, 0),
            anchor: None,
        });
    };
    let root_node = YamlNode::from_syntax(root_syntax).ok_or_else(|| YamlError::Parse {
        line: 1,
        column: 1,
        message: "root YAML node is not a supported value".to_owned(),
    })?;
    convert_yaml_node(&root_node, source)
}

fn map_parser_error(error: &yaml_edit::YamlError) -> YamlError {
    match error {
        yaml_edit::YamlError::Parse {
            message,
            line,
            column,
        } => YamlError::Parse {
            line: line.unwrap_or(1),
            column: column.unwrap_or(1),
            message: message.clone(),
        },
        _ => YamlError::Parse {
            line: 1,
            column: 1,
            message: error.to_string(),
        },
    }
}

fn span_of(position: yaml_edit::TextPosition) -> Result<Span, YamlError> {
    let start = usize::try_from(position.start).map_err(|_| YamlError::Parse {
        line: 1,
        column: 1,
        message: "YAML position start overflows usize".to_owned(),
    })?;
    let end = usize::try_from(position.end).map_err(|_| YamlError::Parse {
        line: 1,
        column: 1,
        message: "YAML position end overflows usize".to_owned(),
    })?;
    if start > end {
        return Err(YamlError::Parse {
            line: 1,
            column: 1,
            message: "YAML node has an inverted span".to_owned(),
        });
    }
    Ok(Span::new(start, end))
}

fn position_span(node: &YamlNode) -> Result<Span, YamlError> {
    span_of(node.byte_range())
}

fn yaml_node_syntax(node: &YamlNode) -> &rowan::SyntaxNode<Lang> {
    match node {
        YamlNode::Scalar(scalar) => scalar.syntax(),
        YamlNode::Mapping(mapping) => mapping.syntax(),
        YamlNode::Sequence(sequence) => sequence.syntax(),
        YamlNode::Alias(alias) => alias.syntax(),
        YamlNode::TaggedNode(tagged) => tagged.syntax(),
    }
}

fn direct_anchor(syntax: &rowan::SyntaxNode<Lang>) -> Option<String> {
    syntax
        .children_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .find(|token| token.kind() == SyntaxKind::ANCHOR)
        .map(|token| {
            token
                .text()
                .strip_prefix('&')
                .unwrap_or_else(|| token.text())
                .to_owned()
        })
}

fn detect_anchor(node: &YamlNode) -> Option<String> {
    let syntax = yaml_node_syntax(node);
    if let Some(anchor) = direct_anchor(syntax) {
        return Some(anchor);
    }
    let parent = syntax.parent()?;
    if matches!(
        parent.kind(),
        SyntaxKind::VALUE | SyntaxKind::SEQUENCE_ENTRY | SyntaxKind::KEY | SyntaxKind::DOCUMENT
    ) {
        return direct_anchor(&parent);
    }
    None
}

fn convert_yaml_node(node: &YamlNode, source: &str) -> Result<Node, YamlError> {
    let span = position_span(node)?;
    let anchor = detect_anchor(node);
    match node {
        YamlNode::Mapping(mapping) => {
            if mapping.is_flow_style() {
                return Ok(Node {
                    kind: NodeKind::Flow,
                    span,
                    anchor,
                });
            }
            let mut entries = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for entry in mapping.entries() {
                let key_node = entry.key_node().ok_or_else(|| YamlError::Parse {
                    line: 1,
                    column: 1,
                    message: "mapping entry has no key".to_owned(),
                })?;
                if detect_anchor(&key_node).is_some() {
                    return Err(YamlError::Parse {
                        line: 1,
                        column: 1,
                        message: "anchored mapping keys are unsupported".to_owned(),
                    });
                }
                let key_scalar = key_node.as_scalar().ok_or_else(|| YamlError::Parse {
                    line: 1,
                    column: 1,
                    message: "non-scalar mapping keys are unsupported".to_owned(),
                })?;
                let key = key_scalar.as_string();
                let key_span = span_of(key_node.byte_range())?;
                if !seen.insert(key.clone()) {
                    return Err(YamlError::Parse {
                        line: 1,
                        column: 1,
                        message: format!("duplicate mapping key {key:?}"),
                    });
                }
                let value_node = entry.value_node().ok_or_else(|| YamlError::Parse {
                    line: 1,
                    column: 1,
                    message: format!("mapping key {key:?} has no value node"),
                })?;
                let value = convert_yaml_node(&value_node, source)?;
                entries.push(Entry {
                    merge: key == "<<",
                    key,
                    key_span,
                    value,
                });
            }
            let has_merge = entries.iter().any(|entry| entry.merge);
            Ok(Node {
                kind: NodeKind::Mapping(Mapping { entries, has_merge }),
                span,
                anchor,
            })
        }
        YamlNode::Sequence(sequence) => {
            if sequence.is_flow_style() {
                return Ok(Node {
                    kind: NodeKind::Flow,
                    span,
                    anchor,
                });
            }
            let mut items = Vec::new();
            for item in sequence.values() {
                items.push(convert_yaml_node(&item, source)?);
            }
            Ok(Node {
                kind: NodeKind::Sequence(Sequence { items }),
                span,
                anchor,
            })
        }
        YamlNode::Scalar(scalar) => convert_scalar(scalar, source, span, anchor),
        YamlNode::Alias(_) => Ok(Node {
            kind: NodeKind::Alias,
            span,
            anchor,
        }),
        YamlNode::TaggedNode(_) => Ok(Node {
            kind: NodeKind::Tagged,
            span,
            anchor,
        }),
    }
}

fn convert_scalar(
    scalar: &EditScalar,
    source: &str,
    span: Span,
    anchor: Option<String>,
) -> Result<Node, YamlError> {
    if scalar.is_null() {
        return Ok(Node {
            kind: NodeKind::Null,
            span,
            anchor,
        });
    }
    let style = ScalarValue::from_scalar(scalar).style();
    if matches!(style, EditScalarStyle::Literal | EditScalarStyle::Folded) {
        return convert_block_scalar(scalar, source, span, style, anchor);
    }
    let scalar_style = match style {
        EditScalarStyle::Plain => ScalarStyle::Plain,
        EditScalarStyle::SingleQuoted => ScalarStyle::SingleQuoted,
        EditScalarStyle::DoubleQuoted => ScalarStyle::DoubleQuoted,
        EditScalarStyle::Literal | EditScalarStyle::Folded => {
            return Err(YamlError::Parse {
                line: 1,
                column: 1,
                message: "unexpected block scalar style".to_owned(),
            });
        }
    };
    let raw_span = span;
    let value_span = match scalar_style {
        ScalarStyle::Plain => raw_span,
        ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted => {
            if span.len() < 2 {
                return Err(YamlError::Parse {
                    line: 1,
                    column: 1,
                    message: "quoted scalar is too short".to_owned(),
                });
            }
            Span::new(span.start + 1, span.end - 1)
        }
    };
    Ok(Node {
        kind: NodeKind::Scalar(ScalarData {
            value: scalar.as_string(),
            style: scalar_style,
            raw_span,
            value_span,
        }),
        span,
        anchor,
    })
}

fn convert_block_scalar(
    scalar: &EditScalar,
    source: &str,
    span: Span,
    edit_style: EditScalarStyle,
    anchor: Option<String>,
) -> Result<Node, YamlError> {
    let raw = source
        .get(span.start..span.end)
        .ok_or_else(|| YamlError::Parse {
            line: 1,
            column: 1,
            message: "block scalar span is outside the source".to_owned(),
        })?;
    let header_end = raw.find('\n').map_or(raw.len(), |index| {
        if index > 0 && raw.as_bytes()[index - 1] == b'\r' {
            index - 1
        } else {
            index
        }
    });
    let header = &raw[..header_end];
    let style = if edit_style == EditScalarStyle::Literal {
        BlockScalarStyle::Literal
    } else {
        BlockScalarStyle::Folded
    };
    let (chomping, explicit_indent) = block_indicators(header);
    let body_start = raw.find('\n').map_or(raw.len(), |index| index + 1);
    let parent_indent = block_parent_indent(scalar, source);
    let body = &raw[body_start..];
    let raw_lines = split_raw_lines(body);
    let base_indent = explicit_indent.map_or_else(
        || {
            raw_lines
                .iter()
                .find_map(|line| {
                    if line.text.trim_start_matches(' ').is_empty() {
                        None
                    } else {
                        Some(line.text.len() - line.text.trim_start_matches(' ').len())
                    }
                })
                .unwrap_or(0)
        },
        |indent| parent_indent + indent,
    );
    let mut lines = Vec::with_capacity(raw_lines.len());
    let mut inner_cursor = 0;
    let mut first_outer = None;
    let mut last_outer_end = None;
    for (index, raw_line) in raw_lines.iter().enumerate() {
        let leading_spaces = raw_line.text.len() - raw_line.text.trim_start_matches(' ').len();
        let strip = leading_spaces.min(base_indent);
        let content = &raw_line.text[strip..];
        let blank = content.is_empty()
            || (leading_spaces < base_indent && content.trim_matches([' ', '\t']).is_empty());
        let (outer_start, len) = if blank {
            (
                span.start + body_start + raw_line.start + raw_line.text.len(),
                0,
            )
        } else {
            (
                span.start + body_start + raw_line.start + strip,
                content.len(),
            )
        };
        if index > 0 {
            inner_cursor += 1;
        }
        if first_outer.is_none() {
            first_outer = Some(outer_start);
        }
        last_outer_end = Some(span.start + body_start + raw_line.start + raw_line.text.len());
        lines.push(BlockLine {
            inner_start: inner_cursor,
            outer_start,
            len,
            is_blank: blank,
        });
        inner_cursor += len;
    }
    let header_span = Span::new(span.start, span.start + header.len());
    let content_span = match (first_outer, last_outer_end) {
        (Some(start), Some(end)) => Span::new(start.min(end), end.max(start)),
        _ => Span::new(header_span.end, header_span.end),
    };
    let value = scalar.as_string();
    Ok(Node {
        kind: NodeKind::BlockScalar(BlockScalarData {
            style,
            chomping,
            header_span,
            content_span,
            value,
            lines,
        }),
        span,
        anchor,
    })
}

struct RawLine<'source> {
    start: usize,
    text: &'source str,
}

fn split_raw_lines(body: &str) -> Vec<RawLine<'_>> {
    let mut lines = Vec::new();
    let mut cursor = 0;
    while cursor < body.len() {
        let line_start = cursor;
        if let Some(relative) = body[cursor..].find('\n') {
            let newline = cursor + relative;
            let text_end = if newline > cursor && body.as_bytes()[newline - 1] == b'\r' {
                newline - 1
            } else {
                newline
            };
            lines.push(RawLine {
                start: line_start,
                text: &body[line_start..text_end],
            });
            cursor = newline + 1;
        } else {
            lines.push(RawLine {
                start: line_start,
                text: &body[line_start..],
            });
            cursor = body.len();
        }
    }
    lines
}

fn block_indicators(header: &str) -> (Chomping, Option<usize>) {
    let indicators: String = header
        .chars()
        .skip(1)
        .take_while(|character| character.is_ascii_digit() || matches!(character, '+' | '-'))
        .collect();
    let chomping = if indicators.contains('-') {
        Chomping::Strip
    } else if indicators.contains('+') {
        Chomping::Keep
    } else {
        Chomping::Clip
    };
    let indent = indicators
        .chars()
        .find(|character| character.is_ascii_digit() && *character != '0')
        .and_then(|character| character.to_digit(10))
        .and_then(|digit| usize::try_from(digit).ok());
    (chomping, indent)
}

fn block_parent_indent(scalar: &EditScalar, source: &str) -> usize {
    let syntax = scalar.syntax();
    let Some(entry) = syntax.ancestors().find(|node| {
        matches!(
            node.kind(),
            SyntaxKind::MAPPING_ENTRY | SyntaxKind::SEQUENCE_ENTRY
        )
    }) else {
        return 0;
    };
    let start = usize::from(entry.text_range().start()).min(source.len());
    let line_start = source[..start].rfind('\n').map_or(0, |index| index + 1);
    // Explicit indentation indicators count from the enclosing mapping key or
    // sequence dash column, not from the line's leading spaces. In a compact
    // sequence mapping (`- key: |2`) those differ because the dash consumes
    // two columns before the key.
    let prefix = &source[line_start..start];
    prefix
        .strip_prefix('\u{feff}')
        .unwrap_or(prefix)
        .chars()
        .count()
}
