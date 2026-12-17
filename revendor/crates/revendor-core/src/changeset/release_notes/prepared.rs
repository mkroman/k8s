//! Release-note body preparation, sanitization and reference linking.

use std::collections::BTreeSet;

use comrak::nodes::{AstNode, NodeLink, NodeValue};
use comrak::{Arena, Options};

use super::{hashes, issues};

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

/// Parses a release-note body once, links full git hashes to `repository`,
/// replaces eligible `#123` references with placeholders, and returns both the
/// rendered `CommonMark` and the referenced issue numbers.
#[must_use]
pub fn prepare_release_note_body(body: &str, repository: &str) -> PreparedReleaseNote {
    let options = options();
    let arena = Arena::new();
    let root = comrak::parse_document(&arena, body, &options);
    remove_html_nodes(root);

    let marker = unique_marker(body);
    let mut issues = BTreeSet::new();
    link_issue_references(&arena, root, &marker, &mut issues);
    link_git_hashes(&arena, root, repository);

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
/// `<!-- 1.28 -->`), links verified `#123` issue references and shortened full
/// git hashes to the upstream repository, and renders `CommonMark`.
#[must_use]
pub(in crate::changeset) fn render_body(
    body: &str,
    repository: &str,
    verified_issues: &BTreeSet<u64>,
) -> String {
    prepare_release_note_body(body, repository).finish(repository, verified_issues)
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

fn options() -> Options<'static> {
    let mut options = Options::default();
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

fn link_git_hashes<'a>(arena: &'a Arena<'a>, root: &'a AstNode<'a>, repository: &str) {
    let candidates: Vec<_> = root
        .descendants()
        .filter(|node| {
            let has_hex = match &node.data.borrow().value {
                NodeValue::Text(text) => text.bytes().any(|byte| byte.is_ascii_hexdigit()),
                _ => false,
            };
            has_hex && !is_inside_skipped_node(node)
        })
        .collect();
    for node in candidates {
        rewrite_git_hashes(arena, node, repository);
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
    for issue in issues::issue_references(text) {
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

fn rewrite_git_hashes<'a>(arena: &'a Arena<'a>, node: &'a AstNode<'a>, repository: &str) {
    let data = node.data.borrow();
    let NodeValue::Text(text) = &data.value else {
        return;
    };
    let mut cursor = 0;
    let mut previous = node;
    for hash in hashes::git_hashes(text) {
        if hash.start > cursor {
            let prefix = text_node(arena, &text[cursor..hash.start]);
            previous.insert_after(prefix);
            previous = prefix;
        }
        let link = hash_link_node(arena, repository, &text[hash.start..hash.end]);
        previous.insert_after(link);
        previous = link;
        cursor = hash.end;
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

fn hash_link_node<'a>(arena: &'a Arena<'a>, repository: &str, hash: &str) -> &'a AstNode<'a> {
    let url = format!("https://github.com/{repository}/commit/{hash}");
    let link = arena.alloc(NodeValue::Link(Box::new(NodeLink::new(url, ""))).into());
    link.append(text_node(arena, &hash[..hashes::SHORT_HASH_LEN]));
    link
}

fn text_node<'a>(arena: &'a Arena<'a>, text: &str) -> &'a AstNode<'a> {
    arena.alloc(NodeValue::Text(text.to_owned().into()).into())
}
