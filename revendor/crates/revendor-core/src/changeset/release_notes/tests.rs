//! Release-note rendering and issue-scanning tests.

use std::collections::BTreeSet;

use super::issues;

fn verified(numbers: &[u64]) -> BTreeSet<u64> {
    numbers.iter().copied().collect()
}

#[test]
fn strips_html_comments_and_links_verified_issues() {
    let sanitized = super::render_body(
        "Fixes #12, pings @team and <b>bold</b>\n<!-- 1.28 -->\nkept",
        "example/demo",
        &verified(&[12]),
    );
    assert!(!sanitized.contains("<!--"), "{sanitized:?}");
    assert!(!sanitized.contains("<b>"), "{sanitized:?}");
    assert!(sanitized.contains("kept"), "{sanitized:?}");
    assert!(
        sanitized.contains("Fixes [#12](https://github.com/example/demo/issues/12)"),
        "{sanitized:?}"
    );
    assert!(sanitized.contains("\\@team"), "{sanitized:?}");
    assert!(!sanitized.contains("&lt;b&gt;"), "{sanitized:?}");
}

#[test]
fn leaves_unverified_issues_unlinked() {
    let sanitized = super::render_body(
        "Fixes #12, #13, and (#14)",
        "example/demo",
        &verified(&[12, 14]),
    );
    assert!(
        sanitized.contains("[#12](https://github.com/example/demo/issues/12)"),
        "{sanitized:?}"
    );
    assert!(
        sanitized.contains("([#14](https://github.com/example/demo/issues/14))"),
        "{sanitized:?}"
    );
    assert!(!sanitized.contains("issues/13"), "{sanitized:?}");
    assert!(sanitized.contains("13"), "{sanitized:?}");
}

#[test]
fn leaves_issue_like_text_in_code_links_and_other_repositories_alone() {
    let sanitized = super::render_body(
        "See [#34](https://example.com), `#56`, <https://example.com/#78>, other/repo#90, #0, and \\#11.\n\n```\n#12\n```",
        "example/demo",
        &verified(&[11, 12, 34, 56, 78, 90]),
    );
    assert!(sanitized.contains("https://example.com"), "{sanitized:?}");
    assert!(sanitized.contains("`#56`"), "{sanitized:?}");
    assert!(sanitized.contains("https://example.com/"), "{sanitized:?}");
    assert!(sanitized.contains("other/repo"), "{sanitized:?}");
    assert!(sanitized.contains("\\#11"), "{sanitized:?}");
    assert!(
        !sanitized.contains("https://github.com/example/demo/issues/"),
        "{sanitized:?}"
    );
    assert!(sanitized.contains("#12"), "{sanitized:?}");
}

#[test]
fn extracts_reference_numbers_from_eligible_text() {
    let prepared = super::prepare_release_note_body(
        "Fixes #12 and (#34).\n`#56` [#78](https://example.com) <!-- #90 -->\n```\n#111\n```",
    );
    assert_eq!(prepared.issues(), &verified(&[12, 34]));
}

#[test]
fn prepared_body_links_all_verified_issues() {
    let prepared = super::prepare_release_note_body("Fixes #12 and #34.");
    assert_eq!(prepared.issues(), &verified(&[12, 34]));
    let rendered = prepared.finish("example/demo", &verified(&[12, 34]));
    assert!(
        rendered.contains("[#12](https://github.com/example/demo/issues/12)"),
        "{rendered}"
    );
    assert!(
        rendered.contains("[#34](https://github.com/example/demo/issues/34)"),
        "{rendered}"
    );
}

#[test]
fn prepared_body_downgrades_only_unverified_links() {
    let prepared = super::prepare_release_note_body("Fixes #12 and #13.");
    let rendered = prepared.finish("example/demo", &verified(&[12]));
    assert!(
        rendered.contains("[#12](https://github.com/example/demo/issues/12)"),
        "{rendered}"
    );
    assert!(!rendered.contains("issues/13"), "{rendered:?}");
    assert!(rendered.contains("\\#13"), "{rendered:?}");
}

#[test]
fn prepared_body_keeps_generated_link_text_inside_code_spans() {
    let prepared = super::prepare_release_note_body(
        "Fixes #12 and `[#13](https://github.com/example/demo/issues/13)`.",
    );
    let rendered = prepared.finish("example/demo", &verified(&[12]));
    assert!(
        rendered.contains("`[#13](https://github.com/example/demo/issues/13)`"),
        "{rendered}"
    );
}

#[test]
fn scans_issue_references_lazily() {
    let text = "#1 and (#23), #456";
    let found: Vec<_> = issues::issue_references(text)
        .map(|issue| (issue.number, &text[issue.start..issue.end]))
        .collect();
    assert_eq!(found, vec![(1, "#1"), (23, "#23"), (456, "#456")]);
}

#[test]
fn rejects_issue_like_text() {
    let text = "# #0 #012 foo#1 a/#1 &#1 #12a #1_2 é#4 #5#6 #7";
    let found: Vec<_> = issues::issue_references(text)
        .map(|issue| issue.number)
        .collect();
    assert_eq!(found, vec![5, 7]);
}
