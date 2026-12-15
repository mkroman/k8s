//! Release-note body sanitization and issue-reference linking.

use std::collections::BTreeSet;

use comrak::Arena;
use comrak::nodes::{AstNode, NodeValue};

/// A sanitized release-note body with issue references linked to the upstream
/// repository, ready to downgrade references that could not be verified.
#[derive(Debug)]
pub struct PreparedReleaseNote {
    rendered: String,
    marker: String,
    issues: BTreeSet<u64>,
}

impl PreparedReleaseNote {
    /// Returns the issue or pull request numbers referenced by the body.
    #[must_use]
    pub const fn issues(&self) -> &BTreeSet<u64> {
        &self.issues
    }

    /// Finalizes the body by keeping links for verified issues and restoring
    /// unverified issue references as plain escaped text.
    #[must_use]
    pub fn finish(self, repository: &str, verified_issues: &BTreeSet<u64>) -> String {
        let mut output = String::with_capacity(self.rendered.len());
        finish_rendered_body(
            &self.rendered,
            &self.marker,
            repository,
            verified_issues,
            &mut output,
        );
        output
    }
}

/// Parses a release-note body once, links every eligible `#123` reference, and
/// returns both the rendered `CommonMark` and the referenced issue numbers.
#[must_use]
pub fn prepare_release_note_body(body: &str) -> PreparedReleaseNote {
    let options = options();
    let arena = Arena::new();
    let root = comrak::parse_document(&arena, body, &options);
    remove_html_nodes(root);

    let marker = unique_marker(body);
    let mut issues = BTreeSet::new();
    link_issue_references(&arena, root, &marker, &mut issues);

    let mut rendered = String::new();
    if comrak::format_commonmark(root, &options, &mut rendered).is_err() {
        rendered.clear();
    }
    PreparedReleaseNote {
        rendered,
        marker,
        issues,
    }
}

/// Parses a release-note body, drops raw HTML nodes (including comments such as
/// `<!-- 1.28 -->`), links verified `#123` issue references to the upstream
/// repository, and renders `CommonMark`.
pub(super) fn render_body(body: &str, repository: &str, verified_issues: &BTreeSet<u64>) -> String {
    prepare_release_note_body(body).finish(repository, verified_issues)
}

fn unique_marker(body: &str) -> String {
    if let Some(character) = ('\u{e000}'..='\u{f8ff}').find(|&character| !body.contains(character))
    {
        return character.to_string();
    }
    let mut marker = String::from("\u{e000}");
    while body.contains(&marker) {
        marker.push('\u{e000}');
    }
    marker
}

fn finish_rendered_body(
    input: &str,
    marker: &str,
    repository: &str,
    verified_issues: &BTreeSet<u64>,
    output: &mut String,
) {
    let mut rest = input;
    while let Some(position) = rest.find(marker) {
        output.push_str(&rest[..position]);
        let after_marker = &rest[position + marker.len()..];
        let digits_len = after_marker.bytes().take_while(u8::is_ascii_digit).count();
        let number_text = &after_marker[..digits_len];
        let close_marker = &after_marker[digits_len..];
        if digits_len > 0
            && close_marker.starts_with(marker)
            && let Ok(number) = number_text.parse::<u64>()
        {
            if verified_issues.contains(&number) {
                output.push_str("[#");
                output.push_str(number_text);
                output.push_str("](https://github.com/");
                output.push_str(repository);
                output.push_str("/issues/");
                output.push_str(number_text);
                output.push(')');
            } else {
                output.push('\\');
                output.push('#');
                output.push_str(number_text);
            }
            rest = &close_marker[marker.len()..];
        } else {
            output.push_str(marker);
            rest = after_marker;
        }
    }
    output.push_str(rest);
}

fn options() -> comrak::Options<'static> {
    let mut options = comrak::Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.extension.footnotes = true;
    options.extension.description_lists = true;
    options.parse.escaped_char_spans = true;
    options
}

fn remove_html_nodes<'a>(root: &'a AstNode<'a>) {
    let html_nodes: Vec<_> = root
        .descendants()
        .filter(|node| {
            matches!(
                node.data.borrow().value,
                NodeValue::HtmlBlock(_) | NodeValue::HtmlInline(_)
            )
        })
        .collect();
    for node in html_nodes {
        node.detach();
    }
}

fn link_issue_references<'a>(
    arena: &'a Arena<'a>,
    root: &'a AstNode<'a>,
    marker: &str,
    issues: &mut BTreeSet<u64>,
) {
    let candidates: Vec<_> = root
        .descendants()
        .filter(|node| {
            let has_hash = match &node.data.borrow().value {
                NodeValue::Text(text) => text.contains('#'),
                _ => false,
            };
            has_hash && !is_inside_skipped_node(node)
        })
        .collect();
    for node in candidates {
        rewrite_issue_references(arena, node, marker, issues);
    }
}

fn is_inside_skipped_node<'a>(node: &'a AstNode<'a>) -> bool {
    node.ancestors().skip(1).any(|ancestor| {
        matches!(
            ancestor.data().value,
            NodeValue::Link(_) | NodeValue::Image(_) | NodeValue::WikiLink(_) | NodeValue::Escaped
        )
    })
}

fn rewrite_issue_references<'a>(
    arena: &'a Arena<'a>,
    node: &'a AstNode<'a>,
    marker: &str,
    issues: &mut BTreeSet<u64>,
) {
    let data = node.data.borrow();
    let NodeValue::Text(text) = &data.value else {
        return;
    };
    let mut cursor = 0;
    let mut previous = node;
    for issue in issue_references(text) {
        issues.insert(issue.number);
        if issue.start > cursor {
            let prefix = text_node(arena, &text[cursor..issue.start]);
            previous.insert_after(prefix);
            previous = prefix;
        }
        let placeholder = marker_node(arena, marker, issue.number);
        previous.insert_after(placeholder);
        previous = placeholder;
        cursor = issue.end;
    }
    if previous.same_node(node) {
        return;
    }
    if cursor < text.len() {
        previous.insert_after(text_node(arena, &text[cursor..]));
    }
    drop(data);
    node.detach();
}

fn marker_node<'a>(arena: &'a Arena<'a>, marker: &str, number: u64) -> &'a AstNode<'a> {
    let number = number.to_string();
    let mut placeholder = String::with_capacity(marker.len() * 2 + number.len());
    placeholder.push_str(marker);
    placeholder.push_str(&number);
    placeholder.push_str(marker);
    arena.alloc(NodeValue::Raw(placeholder).into())
}

fn text_node<'a>(arena: &'a Arena<'a>, text: &str) -> &'a AstNode<'a> {
    arena.alloc(NodeValue::Text(text.to_owned().into()).into())
}

struct IssueReference {
    start: usize,
    end: usize,
    number: u64,
}

struct IssueReferences<'a> {
    text: &'a str,
    index: usize,
}

impl Iterator for IssueReferences<'_> {
    type Item = IssueReference;

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = self.text.as_bytes();
        while self.index < bytes.len() {
            if bytes[self.index] != b'#' {
                self.index += 1;
                continue;
            }
            let start = self.index;
            self.index += 1;
            if !prefix_allows_issue_reference(self.text[..start].chars().next_back()) {
                continue;
            }
            let digits_start = start + 1;
            let mut end = digits_start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let valid_format = end > digits_start
                && bytes[digits_start] != b'0'
                && suffix_allows_issue_reference(self.text[end..].chars().next());
            if !valid_format {
                self.index = end.max(digits_start);
                continue;
            }
            let Ok(number) = self.text[digits_start..end].parse::<u64>() else {
                self.index = end;
                continue;
            };
            self.index = end;
            return Some(IssueReference { start, end, number });
        }
        None
    }
}

const fn issue_references(text: &str) -> IssueReferences<'_> {
    IssueReferences { text, index: 0 }
}

fn prefix_allows_issue_reference(character: Option<char>) -> bool {
    character.is_none_or(|character| {
        !(character.is_alphanumeric() || matches!(character, '_' | '/' | '#' | '&'))
    })
}

fn suffix_allows_issue_reference(character: Option<char>) -> bool {
    character.is_none_or(|character| !(character.is_alphanumeric() || character == '_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verified(numbers: &[u64]) -> BTreeSet<u64> {
        numbers.iter().copied().collect()
    }

    #[test]
    fn strips_html_comments_and_links_verified_issues() {
        let sanitized = render_body(
            "Fixes #12, pings @team and <b>bold</b>\n<!-- 1.28 -->\nkept",
            "example/demo",
            &verified(&[12]),
        );
        assert!(!sanitized.contains("<!--"));
        assert!(!sanitized.contains("<b>"));
        assert!(sanitized.contains("kept"));
        assert!(sanitized.contains("Fixes [#12](https://github.com/example/demo/issues/12)"));
        assert!(sanitized.contains("\\@team"));
        assert!(!sanitized.contains("&lt;b&gt;"));
    }

    #[test]
    fn leaves_unverified_issues_unlinked() {
        let sanitized = render_body(
            "Fixes #12, #13, and (#14)",
            "example/demo",
            &verified(&[12, 14]),
        );
        assert!(sanitized.contains("[#12](https://github.com/example/demo/issues/12)"));
        assert!(sanitized.contains("([#14](https://github.com/example/demo/issues/14))"));
        assert!(!sanitized.contains("issues/13"), "{sanitized:?}");
        assert!(sanitized.contains("13"));
    }

    #[test]
    fn leaves_issue_like_text_in_code_links_and_other_repositories_alone() {
        let sanitized = render_body(
            "See [#34](https://example.com), `#56`, <https://example.com/#78>, other/repo#90, #0, and \\#11.\n\n```\n#12\n```",
            "example/demo",
            &verified(&[11, 12, 34, 56, 78, 90]),
        );
        assert!(sanitized.contains("https://example.com"));
        assert!(sanitized.contains("`#56`"));
        assert!(sanitized.contains("https://example.com/"), "{sanitized:?}");
        assert!(sanitized.contains("other/repo"));
        assert!(sanitized.contains("\\#11"));
        assert!(
            !sanitized.contains("https://github.com/example/demo/issues/"),
            "{sanitized:?}"
        );
        assert!(sanitized.contains("#12"));
    }

    #[test]
    fn extracts_reference_numbers_from_eligible_text() {
        let prepared = prepare_release_note_body(
            "Fixes #12 and (#34).\n`#56` [#78](https://example.com) <!-- #90 -->\n```\n#111\n```",
        );
        assert_eq!(prepared.issues(), &verified(&[12, 34]));
    }

    #[test]
    fn prepared_body_links_all_verified_issues() {
        let prepared = prepare_release_note_body("Fixes #12 and #34.");
        assert_eq!(prepared.issues(), &verified(&[12, 34]));
        let rendered = prepared.finish("example/demo", &verified(&[12, 34]));
        assert!(rendered.contains("[#12](https://github.com/example/demo/issues/12)"));
        assert!(rendered.contains("[#34](https://github.com/example/demo/issues/34)"));
    }

    #[test]
    fn prepared_body_downgrades_only_unverified_links() {
        let prepared = prepare_release_note_body("Fixes #12 and #13.");
        let rendered = prepared.finish("example/demo", &verified(&[12]));
        assert!(rendered.contains("[#12](https://github.com/example/demo/issues/12)"));
        assert!(!rendered.contains("issues/13"), "{rendered:?}");
        assert!(rendered.contains("\\#13"), "{rendered:?}");
    }

    #[test]
    fn prepared_body_keeps_generated_link_text_inside_code_spans() {
        let prepared = prepare_release_note_body(
            "Fixes #12 and `[#13](https://github.com/example/demo/issues/13)`.",
        );
        let rendered = prepared.finish("example/demo", &verified(&[12]));
        assert!(rendered.contains("`[#13](https://github.com/example/demo/issues/13)`"));
    }

    #[test]
    fn scans_issue_references_lazily() {
        let text = "#1 and (#23), #456";
        let found: Vec<_> = issue_references(text)
            .map(|issue| (issue.number, &text[issue.start..issue.end]))
            .collect();
        assert_eq!(found, vec![(1, "#1"), (23, "#23"), (456, "#456")]);
    }

    #[test]
    fn rejects_issue_like_text() {
        let text = "# #0 #012 foo#1 a/#1 &#1 #12a #1_2 é#4 #5#6 #7";
        let found: Vec<_> = issue_references(text).map(|issue| issue.number).collect();
        assert_eq!(found, vec![5, 7]);
    }
}
