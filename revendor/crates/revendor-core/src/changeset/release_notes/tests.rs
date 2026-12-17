//! Release-note rendering, issue-scanning and hash-scanning tests.

use std::collections::BTreeSet;

use super::{hashes, issues};

const GIT_HASH: &str = "c0fb624ac3586e5a4158e1a9030b0c660515dfdd";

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
        "example/demo",
    );
    assert_eq!(prepared.issues(), &verified(&[12, 34]));
}

#[test]
fn prepared_body_links_all_verified_issues() {
    let prepared = super::prepare_release_note_body("Fixes #12 and #34.", "example/demo");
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
    let prepared = super::prepare_release_note_body("Fixes #12 and #13.", "example/demo");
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
        "example/demo",
    );
    let rendered = prepared.finish("example/demo", &verified(&[12]));
    assert!(
        rendered.contains("`[#13](https://github.com/example/demo/issues/13)`"),
        "{rendered}"
    );
}

#[test]
fn links_and_shortens_full_git_hashes_to_the_source_repository() {
    let sanitized = super::render_body(
        &format!("- {GIT_HASH}: fix the thing"),
        "argoproj/argo-cd",
        &verified(&[]),
    );
    assert!(
        sanitized.contains(&format!(
            "[c0fb624](https://github.com/argoproj/argo-cd/commit/{GIT_HASH})"
        )),
        "{sanitized:?}"
    );
    assert_eq!(sanitized.matches(GIT_HASH).count(), 1, "{sanitized:?}");
    assert!(
        !sanitized.contains(&format!("- {GIT_HASH}:")),
        "{sanitized:?}"
    );
}

#[test]
fn leaves_hash_like_text_in_code_links_and_invalid_tokens_alone() {
    let short = &GIT_HASH[..7];
    let longer = format!("{GIT_HASH}0");
    let prefixed = format!("x{GIT_HASH}");
    let suffixed = format!("{GIT_HASH}z");
    let sha256 = format!("{}{}", GIT_HASH, "0123456789abcdef0123456789abcdef");
    let body = format!(
        "See [{GIT_HASH}](https://example.com), `{GIT_HASH}`, <https://example.com/commit/{GIT_HASH}>, /commit/{GIT_HASH}, {short}, {longer}, {prefixed}, {suffixed}, {sha256}, and \\[x].\n\n```\n{GIT_HASH}\n```"
    );
    let sanitized = super::render_body(&body, "example/demo", &verified(&[]));
    assert!(sanitized.contains("https://example.com"), "{sanitized:?}");
    assert!(
        sanitized.contains(&format!("`{GIT_HASH}`")),
        "{sanitized:?}"
    );
    assert!(
        !sanitized.contains("https://github.com/example/demo/commit/"),
        "{sanitized:?}"
    );
    assert!(sanitized.contains(short), "{sanitized:?}");
    assert!(sanitized.contains(&longer), "{sanitized:?}");
    assert!(sanitized.contains(&prefixed), "{sanitized:?}");
    assert!(sanitized.contains(&suffixed), "{sanitized:?}");
    assert!(sanitized.contains(&sha256), "{sanitized:?}");
}

#[test]
fn scans_full_git_hashes_lazily() {
    let text = format!("see {GIT_HASH}: and ({GIT_HASH})");
    let found: Vec<_> = hashes::git_hashes(&text)
        .map(|hash| &text[hash.start..hash.end])
        .collect();
    assert_eq!(found, vec![GIT_HASH, GIT_HASH]);
}

#[test]
fn rejects_hash_like_tokens() {
    let short = &GIT_HASH[..39];
    let longer = format!("{GIT_HASH}0");
    let prefixed = format!("x{GIT_HASH}");
    let suffixed = format!("{GIT_HASH}z");
    let path = format!("/{GIT_HASH}");
    let text = format!("{short} {longer} {prefixed} {suffixed} {path}");
    assert!(hashes::git_hashes(&text).next().is_none());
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
