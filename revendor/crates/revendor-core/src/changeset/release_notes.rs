//! Release-note body sanitization and issue-reference linking.

use std::collections::BTreeSet;

use comrak::Arena;
use comrak::nodes::{AstNode, NodeLink, NodeValue};

/// Returns the issue or pull request numbers referenced by a release-note body.
///
/// References inside HTML, code, existing links, escaped text and cross-repository
/// references are ignored.
#[must_use]
pub fn issue_reference_numbers(body: &str) -> BTreeSet<u64> {
    let options = options();
    let arena = Arena::new();
    let root = comrak::parse_document(&arena, body, &options);
    remove_html_nodes(root);

    let mut numbers = BTreeSet::new();
    for node in root.descendants() {
        if is_inside_skipped_node(node) {
            continue;
        }
        let text = {
            let data = node.data.borrow();
            match &data.value {
                NodeValue::Text(text) if text.contains('#') => text.to_string(),
                _ => continue,
            }
        };
        numbers.extend(issue_references(&text).map(|issue| issue.number));
    }
    numbers
}

/// Parses a release-note body, drops raw HTML nodes (including comments such as
/// `<!-- 1.28 -->`), links verified `#123` issue references to the upstream
/// repository, and renders `CommonMark`.
pub(super) fn render_body(body: &str, repository: &str, verified_issues: &BTreeSet<u64>) -> String {
    let options = options();
    let arena = Arena::new();
    let root = comrak::parse_document(&arena, body, &options);
    remove_html_nodes(root);
    link_issue_references(&arena, root, repository, verified_issues);

    let mut output = String::new();
    if comrak::format_commonmark(root, &options, &mut output).is_err() {
        output.clear();
    }
    output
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
    repository: &str,
    verified_issues: &BTreeSet<u64>,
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
        rewrite_issue_references(arena, node, repository, verified_issues);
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
    repository: &str,
    verified_issues: &BTreeSet<u64>,
) {
    let text = {
        let data = node.data.borrow();
        let NodeValue::Text(text) = &data.value else {
            return;
        };
        text.to_string()
    };
    let mut cursor = 0;
    let mut previous = node;
    for issue in issue_references(&text) {
        if !verified_issues.contains(&issue.number) {
            continue;
        }
        if issue.start > cursor {
            let prefix = text_node(arena, &text[cursor..issue.start]);
            previous.insert_after(prefix);
            previous = prefix;
        }
        let link = issue_link_node(arena, repository, issue.number);
        previous.insert_after(link);
        previous = link;
        cursor = issue.end;
    }
    if previous.same_node(node) {
        return;
    }
    if cursor < text.len() {
        previous.insert_after(text_node(arena, &text[cursor..]));
    }
    node.detach();
}

fn issue_link_node<'a>(arena: &'a Arena<'a>, repository: &str, number: u64) -> &'a AstNode<'a> {
    let url = format!("https://github.com/{repository}/issues/{number}");
    let link = arena.alloc(NodeValue::Link(Box::new(NodeLink::new(url, ""))).into());
    // The CommonMark formatter escapes `#` in text labels; the label is only
    // `#` plus ASCII digits, so emit it verbatim inside the link node.
    let label = arena.alloc(NodeValue::Raw(format!("#{number}")).into());
    link.append(label);
    link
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
        let numbers = issue_reference_numbers(
            "Fixes #12 and (#34).\n`#56` [#78](https://example.com) <!-- #90 -->\n```\n#111\n```",
        );
        assert_eq!(numbers, verified(&[12, 34]));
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
