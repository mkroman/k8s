//! Lossless YAML document parsing, locating, and scalar editing.

use std::fmt::Display;

use crate::edit::{Span, SpanEdit};
use crate::validation;

use super::error::YamlError;
use super::model::{
    BlockScalarNode, Mapping, MappingNode, Node, NodeKind, ResolvedNode, ScalarEntry, ScalarNode,
    ScalarStyle, Sequence, SequenceNode, YamlPath,
};
use super::parse;

/// A parsed YAML source document with lossless spans.
#[derive(Debug, Clone)]
pub struct YamlDocument<'source> {
    source: &'source str,
    pub(crate) root: Node,
}

impl<'source> YamlDocument<'source> {
    /// Parses a supported concrete-syntax YAML document.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError`] for invalid YAML, duplicate keys, or unsupported
    /// concrete syntax that the locator cannot safely edit.
    pub fn parse(source: &'source str) -> Result<Self, YamlError> {
        let root = parse::parse_document(source)?;
        Ok(Self { source, root })
    }

    /// Returns the original source.
    #[must_use]
    pub const fn source(&self) -> &'source str {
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
                if validation::contains_expression(&scalar.value) {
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
    pub fn scalar_entries(&self) -> Vec<ScalarEntry> {
        let mut entries = Vec::new();
        let mut path = Vec::new();
        collect_scalar_entries(&self.root, &mut path, &mut entries);
        entries
    }

    pub(crate) fn resolve_raw(&self, path: &YamlPath) -> Result<&Node, YamlError> {
        let mut current = &self.root;
        for (index, segment) in path.segments().iter().enumerate() {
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

fn collect_scalar_entries(node: &Node, path: &mut Vec<String>, entries: &mut Vec<ScalarEntry>) {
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
        NodeKind::Scalar(scalar) => entries.push(ScalarEntry {
            path: YamlPath::new(path.iter().cloned()),
            scalar: ScalarNode {
                value: scalar.value.clone(),
                style: scalar.style,
                raw_span: scalar.raw_span,
                value_span: scalar.value_span,
            },
        }),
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
    if validation::contains_expression(new_value) {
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
    use crate::edit::{EditSet, Span, SpanEdit};

    use super::super::error::YamlError;
    use super::super::model::{
        BlockScalarNode, BlockScalarStyle, Chomping, NodeKind, ResolvedNode, ScalarNode,
        ScalarStyle, YamlPath,
    };
    use super::YamlDocument;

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
            let edits = EditSet::try_new(source, [edit]).expect("set");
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
        let edited = EditSet::try_new(source, [edit])
            .expect("set")
            .apply_verified()
            .expect("apply");
        assert_eq!(
            edited,
            "image:\r\n  tag: \"1.2.4\" # trailing\r\nsha: abc\r\n"
        );
        super::verify_scalar(&edited, &p, "1.2.4").expect("reparse verification");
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
        let scalar = ScalarNode {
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
        let edited = EditSet::try_new(source, [edit])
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
        assert_eq!(
            entries.len(),
            1,
            "only the literal nested scalar is discovered"
        );
        assert_eq!(entries[0].path.segments(), ["a", "b"]);
        assert_eq!(entries[0].scalar.value, "value");
    }

    #[test]
    fn rejects_edit_overlaps_and_out_of_bounds_spans() {
        let source = "abc";
        assert!(
            EditSet::try_new(
                source,
                [
                    SpanEdit::new(Span::new(0, 2), "x"),
                    SpanEdit::new(Span::new(1, 3), "y")
                ]
            )
            .is_err()
        );
        assert!(EditSet::try_new(source, [SpanEdit::new(Span::new(0, 4), "x")]).is_err());
        let edits = EditSet::try_new(source, [SpanEdit::new(Span::new(1, 2), "B")]).expect("edits");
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
        let edited = EditSet::try_new(source, [edit])
            .expect("set")
            .apply_verified()
            .expect("apply");
        super::verify_scalar(&edited, &path(&["a"]), "ghcr.io/org/app:v1.2.3")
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
        let edited = EditSet::try_new(source, [SpanEdit::new(outer_span, inner_edit.replacement)])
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
