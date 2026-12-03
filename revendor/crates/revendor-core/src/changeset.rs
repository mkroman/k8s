//! Change planning, application, and the generated pull request body.

use std::collections::BTreeMap;
use std::path::Path;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::catalog::Component;
use crate::error::{CoreError, Result};
use crate::lock::{DigestKind, LOCK_FORMAT, Lock};
use crate::model::{CommitInfo, ReleaseNote};
use crate::summary::{Summary, summarize};
use crate::util::{
    basename, delete_file, escape_markdown, read_bytes, read_text, render, sha256_hex, write_file,
};

/// Schema version of the change set format.
pub const CHANGESET_FORMAT: u32 = 1;

/// A fully described update that can be reviewed, applied, or published.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeSet {
    /// Change set schema version.
    pub format: u32,
    /// Version of `revendor` that produced the change set.
    pub tool_version: String,
    /// Component name.
    pub component: String,
    /// Target version.
    pub version: String,
    /// Previously locked version, when there was one.
    pub previous_version: Option<String>,
    /// Upstream tag.
    pub tag: String,
    /// Full commit SHA the tag resolved to.
    pub commit: String,
    /// Default-branch commit the change set was planned against.
    pub base: String,
    /// Whether GitHub reports the commit as verified.
    pub verified: bool,
    /// Digest of the new vendored file.
    pub digest: String,
    /// Where the digest came from.
    pub digest_kind: DigestKind,
    /// Immutable upstream reference.
    pub source_ref: String,
    /// Repository-relative path of the vendored file.
    pub file: String,
    /// Release URL, when the source has one.
    pub release_url: Option<String>,
    /// Release notes for every version between the locked and target release.
    pub release_notes: Vec<ReleaseNote>,
    /// File writes and deletes, in crash-safe order.
    pub files: Vec<FileChange>,
    /// Structural summary of the manifest change.
    pub summary: Summary,
    /// Suggested commit title.
    pub commit_title: String,
    /// Pull request title.
    pub pr_title: String,
    /// Pull request body.
    pub pr_body: String,
}

/// A single file operation in a change set.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum FileChange {
    /// Write the full file contents.
    Write {
        /// Repository-relative path.
        path: String,
        /// SHA-256 of the new contents.
        sha256: String,
        /// Size of the new contents in bytes.
        size: u64,
        /// New contents, base64 encoded.
        content_base64: String,
    },
    /// Delete the file.
    Delete {
        /// Repository-relative path.
        path: String,
        /// SHA-256 of the contents being deleted.
        sha256: String,
    },
}

impl FileChange {
    /// Returns the repository-relative path.
    #[must_use]
    pub fn path(&self) -> &str {
        match self {
            Self::Write { path, .. } | Self::Delete { path, .. } => path,
        }
    }

    /// Returns the recorded SHA-256 digest.
    #[must_use]
    pub fn sha256(&self) -> &str {
        match self {
            Self::Write { sha256, .. } | Self::Delete { sha256, .. } => sha256,
        }
    }

    /// Builds a write operation from raw bytes.
    #[must_use]
    pub fn write(path: &str, bytes: &[u8]) -> Self {
        Self::Write {
            path: path.to_owned(),
            sha256: sha256_hex(bytes),
            size: bytes.len() as u64,
            content_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    /// Decodes the contents of a write operation.
    pub fn decode(&self) -> Result<Vec<u8>> {
        match self {
            Self::Write {
                path,
                content_base64,
                ..
            } => base64::engine::general_purpose::STANDARD
                .decode(content_base64)
                .map_err(|error| CoreError::Base64 {
                    context: path.clone(),
                    message: error.to_string(),
                }),
            Self::Delete { path, .. } => Err(CoreError::Base64 {
                context: path.clone(),
                message: "delete operation has no contents".to_owned(),
            }),
        }
    }
}

/// The upstream artifact selected for an update.
#[derive(Debug, Clone)]
pub struct Upstream<'a> {
    /// Target semantic version.
    pub version: &'a semver::Version,
    /// Upstream tag.
    pub tag: &'a str,
    /// Commit the tag resolved to.
    pub commit: &'a CommitInfo,
    /// Digest of the downloaded bytes.
    pub digest: String,
    /// Where the digest came from.
    pub digest_kind: DigestKind,
    /// Immutable upstream reference.
    pub source_ref: String,
    /// Downloaded bytes.
    pub bytes: &'a [u8],
    /// Release URL.
    pub release_url: Option<String>,
    /// Release notes for the versions being updated through.
    pub notes: &'a [ReleaseNote],
}

/// Settings shared by every change set built in one run.
#[derive(Debug, Clone, Copy)]
pub struct BuildOptions<'a> {
    /// Version of `revendor` writing the change set.
    pub tool_version: &'a str,
    /// Directory holding the per-component lock files.
    pub lock_dir: &'a str,
    /// Default-branch commit the plan is based on.
    pub base: &'a str,
    /// Whether a release that removes CRDs may proceed.
    pub allow_crd_removal: bool,
}

/// Builds a change set from the current repository state and an upstream artifact.
pub fn build(
    root: &Path,
    component: &Component,
    previous: Option<&Lock>,
    upstream: &Upstream<'_>,
    options: &BuildOptions<'_>,
) -> Result<ChangeSet> {
    let version = upstream.version.to_string();
    let actual = format!("sha256:{}", sha256_hex(upstream.bytes));
    if actual != upstream.digest {
        return Err(CoreError::Assertion {
            component: component.name.clone(),
            message: format!(
                "downloaded bytes hash to {actual}, expected {}",
                upstream.digest
            ),
        });
    }

    let old_version = previous.map(|lock| lock.version.clone());
    let old_file = previous.map(|lock| lock.file.clone());
    let old_bytes = match previous {
        Some(lock) => read_bytes(root, &lock.file).ok(),
        None => None,
    };
    let new_file = component.file_for(&version)?;

    for assertion in &component.assertions {
        let text = render(
            &assertion.text,
            old_version.as_deref().unwrap_or(&version),
            &version,
        );
        let found = count_occurrences(upstream.bytes, text.as_bytes());
        if found != assertion.count {
            return Err(CoreError::Assertion {
                component: component.name.clone(),
                message: format!(
                    "{:?} occurs {found} times in the downloaded file, expected {}",
                    text, assertion.count
                ),
            });
        }
    }

    let mut writes = Vec::new();
    let file_changed = old_bytes.as_deref() != Some(upstream.bytes)
        || old_file.as_deref() != Some(new_file.as_str());
    if file_changed {
        writes.push(FileChange::write(&new_file, upstream.bytes));
    }

    let current_version = old_version.clone().unwrap_or_else(|| version.clone());
    let mut edited: BTreeMap<String, String> = BTreeMap::new();
    for edit in &component.edits {
        let content = match edited.get(&edit.path) {
            Some(content) => content.clone(),
            None => read_text(root, &edit.path)?,
        };
        let find = render(&edit.find, &current_version, &version);
        let replace = render(&edit.replace, &current_version, &version);
        let found = content.matches(&find).count();
        if found != edit.count {
            return Err(CoreError::Component {
                component: component.name.clone(),
                message: format!(
                    "edit {:?} matched {found} times in {}, expected {}",
                    find, edit.path, edit.count
                ),
            });
        }
        let updated = content.replace(&find, &replace);
        if updated.matches(&replace).count() < edit.count {
            return Err(CoreError::Component {
                component: component.name.clone(),
                message: format!("edit {find:?} did not produce {replace:?}"),
            });
        }
        edited.insert(edit.path.clone(), updated);
    }
    for (path, content) in &edited {
        let original = read_text(root, path)?;
        if &original != content {
            writes.push(FileChange::write(path, content.as_bytes()));
        }
    }

    if let Some(previous) = previous
        && previous.file != new_file
    {
        {
            let old_name = basename(&previous.file);
            let new_name = basename(&new_file);
            for reference in &component.references {
                let content = read_text(root, reference)?;
                let found = content.matches(old_name).count();
                if found != 1 {
                    return Err(CoreError::Component {
                        component: component.name.clone(),
                        message: format!(
                            "reference {reference} contains {old_name:?} {found} times, expected once"
                        ),
                    });
                }
                let updated = content.replace(old_name, new_name);
                writes.push(FileChange::write(reference, updated.as_bytes()));
            }
        }
    }

    let lock = Lock {
        format: LOCK_FORMAT,
        tool_version: options.tool_version.to_owned(),
        name: component.name.clone(),
        version: version.clone(),
        tag: upstream.tag.to_owned(),
        commit: upstream.commit.sha.clone(),
        verified: upstream.commit.verified,
        digest: upstream.digest.clone(),
        digest_kind: upstream.digest_kind,
        source_ref: upstream.source_ref.clone(),
        file: new_file.clone(),
        size: upstream.bytes.len() as u64,
        hold: previous.is_some_and(|lock| lock.hold),
    };
    let lock_path = Lock::path_for(options.lock_dir, &component.name);
    writes.push(FileChange::write(&lock_path, lock.to_toml()?.as_bytes()));

    let mut deletes = Vec::new();
    if let Some(previous) = previous
        && previous.file != new_file
    {
        {
            deletes.push(FileChange::Delete {
                path: previous.file.clone(),
                sha256: format!("sha256:{}", previous.digest_hex()),
            });
        }
    }
    writes.extend(deletes);

    let summary = summarize(old_bytes.as_deref().unwrap_or_default(), upstream.bytes);
    if !summary.crds_removed.is_empty() && !options.allow_crd_removal {
        return Err(CoreError::Refused {
            component: component.name.clone(),
            message: format!(
                "the new release removes CRDs ({}); pass --allow-crd-removal if the stored resources are safe to lose",
                summary.crds_removed.join(", ")
            ),
        });
    }
    let title = component.title_for(&version);
    let mut changeset = ChangeSet {
        format: CHANGESET_FORMAT,
        tool_version: options.tool_version.to_owned(),
        component: component.name.clone(),
        version,
        previous_version: old_version,
        tag: upstream.tag.to_owned(),
        commit: upstream.commit.sha.clone(),
        verified: upstream.commit.verified,
        digest: upstream.digest.clone(),
        digest_kind: upstream.digest_kind,
        source_ref: upstream.source_ref.clone(),
        file: new_file.clone(),
        base: options.base.to_owned(),
        release_url: upstream.release_url.clone(),
        release_notes: upstream.notes.to_vec(),
        files: writes,
        summary,
        commit_title: title.clone(),
        pr_title: title,
        pr_body: String::new(),
    };
    changeset.pr_body = render_pr_body(&changeset, component);
    Ok(changeset)
}

fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || haystack.len() < needle.len() {
        return 0;
    }
    haystack
        .windows(needle.len())
        .filter(|window| *window == needle)
        .count()
}

/// Applies a change set to a worktree.
///
/// Writes happen first, deletes last, so a crash leaves either the old file or
/// the new one in place, never a reference to a file that does not exist.
pub fn apply(root: &Path, changeset: &ChangeSet) -> Result<()> {
    let mut deletes = Vec::new();
    for change in &changeset.files {
        match change {
            FileChange::Write {
                path,
                sha256,
                content_base64,
                ..
            } => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(content_base64)
                    .map_err(|error| CoreError::Base64 {
                        context: path.clone(),
                        message: error.to_string(),
                    })?;
                let actual = sha256_hex(&bytes);
                if &actual != sha256 {
                    return Err(CoreError::Assertion {
                        component: changeset.component.clone(),
                        message: format!("change set payload for {path} hashes to {actual}"),
                    });
                }
                write_file(root, path, &bytes)?;
                let written = read_bytes(root, path)?;
                if sha256_hex(&written) != *sha256 {
                    return Err(CoreError::Assertion {
                        component: changeset.component.clone(),
                        message: format!("{path} did not retain its contents after writing"),
                    });
                }
            }
            FileChange::Delete { path, .. } => deletes.push(path.clone()),
        }
    }
    for path in deletes {
        delete_file(root, &path)?;
    }
    Ok(())
}

/// GitHub's maximum pull request body length, in characters.
pub const PR_BODY_LIMIT: usize = 65_536;

fn render_pr_body(changeset: &ChangeSet, component: &Component) -> String {
    let mut prefix = String::new();
    let previous = changeset
        .previous_version
        .as_deref()
        .unwrap_or("none")
        .to_owned();
    prefix.push_str(&format!(
        "## {}: {} → {}\n\n",
        escape_markdown(&changeset.component),
        escape_markdown(&previous),
        escape_markdown(&changeset.version)
    ));
    prefix.push_str("| | |\n|---|---|\n");
    if let Some(url) = &changeset.release_url {
        prefix.push_str(&format!("| Release | {} |\n", escape_markdown(url)));
    }
    prefix.push_str(&format!(
        "| Tag | `{}` |\n",
        escape_markdown(&changeset.tag)
    ));
    prefix.push_str(&format!(
        "| Commit | `{}` (verified: {}) |\n",
        escape_markdown(&changeset.commit),
        if changeset.verified { "yes" } else { "no" }
    ));
    prefix.push_str(&format!(
        "| Digest | `{}` ({}) |\n",
        escape_markdown(&changeset.digest),
        changeset.digest_kind.label()
    ));
    prefix.push_str(&format!(
        "| File | `{}` |\n",
        escape_markdown(&changeset.file)
    ));
    prefix.push_str("\n### Manifest changes\n\n");
    push_list(&mut prefix, "CRDs added", &changeset.summary.crds_added);
    push_list(&mut prefix, "CRDs removed", &changeset.summary.crds_removed);
    push_list(&mut prefix, "Kinds added", &changeset.summary.kinds_added);
    push_list(
        &mut prefix,
        "Kinds removed",
        &changeset.summary.kinds_removed,
    );
    push_list(&mut prefix, "Images added", &changeset.summary.images_added);
    push_list(
        &mut prefix,
        "Images removed",
        &changeset.summary.images_removed,
    );
    prefix.push_str(&format!(
        "- Lines: +{} −{}\n",
        changeset.summary.lines_added, changeset.summary.lines_removed
    ));
    prefix.push_str(&format!(
        "- Documents: {} → {}\n",
        changeset.summary.documents_before, changeset.summary.documents_after
    ));

    let mut suffix = String::new();
    if !component.validate.is_empty() {
        suffix.push_str("\n### Validation\n\n");
        suffix.push_str("The updater runs the catalog's validation tasks before publishing:\n\n");
        for task in &component.validate {
            suffix.push_str(&format!("- `mise run {}`\n", escape_markdown(task)));
        }
    }
    suffix.push_str("\n---\n\nGenerated by `revendor`. Review the manifest diff before merging.\n");

    assemble_body(
        &prefix,
        &render_release_notes(&changeset.release_notes),
        &suffix,
    )
}

fn render_release_notes(notes: &[ReleaseNote]) -> String {
    if notes.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n### Release notes\n\n");
    for note in notes {
        out.push_str(&format!(
            "- [{}]({})\n",
            escape_markdown(&note.version),
            note.url
        ));
    }
    for note in notes {
        out.push_str(&format!(
            "\n#### [{}]({})\n\n",
            escape_markdown(&note.version),
            note.url
        ));
        match &note.body {
            Some(body) => {
                let sanitized = sanitize_release_note(body);
                out.push_str(&sanitized);
                if !sanitized.ends_with('\n') {
                    out.push('\n');
                }
            }
            None => out.push_str("_No release notes were published for this version._\n"),
        }
    }
    out
}

/// Parses a release-note body, drops raw HTML nodes (including comments such as
/// `<!-- 1.28 -->`), and renders safe HTML.
fn sanitize_release_note(body: &str) -> String {
    let mut options = comrak::Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.extension.footnotes = true;
    options.extension.description_lists = true;

    let arena = comrak::Arena::new();
    let root = comrak::parse_document(&arena, body, &options);
    let mut html_nodes = Vec::new();
    for node in root.descendants() {
        let is_html = matches!(
            node.data.borrow().value,
            comrak::nodes::NodeValue::HtmlBlock(_) | comrak::nodes::NodeValue::HtmlInline(_)
        );
        if is_html {
            html_nodes.push(node);
        }
    }
    for node in html_nodes {
        node.detach();
    }

    let mut output = String::new();
    if comrak::format_html(root, &options, &mut output).is_err() {
        output.clear();
    }
    encode_html_text(&output)
}

/// Encodes mentions and issue references in HTML text so they cannot ping or
/// close issues, without touching link destinations.
fn encode_html_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for character in html.chars() {
        match character {
            '<' => {
                in_tag = true;
                out.push(character);
            }
            '>' => {
                in_tag = false;
                out.push(character);
            }
            '@' if !in_tag => out.push_str("&#64;"),
            '#' if !in_tag => out.push_str("&#35;"),
            other => out.push(other),
        }
    }
    out
}

fn assemble_body(prefix: &str, notes: &str, suffix: &str) -> String {
    let prefix_len = prefix.chars().count();
    let suffix_len = suffix.chars().count();
    let notes_len = notes.chars().count();
    if prefix_len + notes_len + suffix_len <= PR_BODY_LIMIT {
        return format!("{prefix}{notes}{suffix}");
    }
    let marker = "\n_Release notes truncated; open the release links for the full text._\n";
    let budget = PR_BODY_LIMIT.saturating_sub(prefix_len + suffix_len + marker.chars().count());
    let mut truncated: String = notes.chars().take(budget).collect();
    if let Some(index) = truncated.rfind('\n') {
        truncated.truncate(index);
    }
    let mut body = format!("{prefix}{truncated}{marker}{suffix}");
    if body.chars().count() > PR_BODY_LIMIT {
        body = body.chars().take(PR_BODY_LIMIT).collect();
    }
    body
}

fn push_list(body: &mut String, label: &str, values: &[String]) {
    if values.is_empty() {
        return;
    }
    body.push_str(&format!("- {label}:\n"));
    for value in values {
        body.push_str(&format!("  - `{}`\n", escape_markdown(value)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crate::lock::DigestKind;

    fn component() -> Component {
        let text = r#"
[[components]]
name = "demo"
repository = "example/demo"
file = "demo/manifests/demo-v{version}.yaml"
references = ["demo/kustomization.yaml"]
source = { kind = "release-asset", asset = "demo.yaml" }
"#;
        let catalog: Catalog = toml::from_str(text).expect("catalog parses");
        catalog.components[0].clone()
    }

    #[test]
    fn rewrites_inline_version_pins() {
        let text = r#"
[[components]]
name = "demo"
repository = "example/demo"
file = "demo/manifests/demo-v{version}.yaml"
source = { kind = "release-asset", asset = "demo.yaml" }

[[components.edits]]
path = "demo/pins.yaml"
find = "app.kubernetes.io/version: {current_version}"
replace = "app.kubernetes.io/version: {version}"
count = 2

[[components.edits]]
path = "demo/pins.yaml"
find = "admission-webhook:v{current_version}"
replace = "admission-webhook:v{version}"
count = 1
"#;
        let catalog: Catalog = toml::from_str(text).expect("catalog parses");
        let component = catalog.components[0].clone();
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::create_dir_all(root.join("demo/manifests")).expect("dirs");
        std::fs::write(
            root.join("demo/manifests/demo-v1.0.0.yaml"),
            b"kind: Service\n",
        )
        .expect("write");
        std::fs::write(
            root.join("demo/pins.yaml"),
            b"app.kubernetes.io/version: 1.0.0\napp.kubernetes.io/version: 1.0.0\nimage: example/admission-webhook:v1.0.0\n",
        )
        .expect("pins");
        let previous = Lock {
            format: LOCK_FORMAT,
            tool_version: "0.1.0".to_owned(),
            name: "demo".to_owned(),
            version: "1.0.0".to_owned(),
            tag: "v1.0.0".to_owned(),
            commit: "a".repeat(40),
            verified: true,
            digest: format!("sha256:{}", "b".repeat(64)),
            digest_kind: DigestKind::Asset,
            source_ref: "release-asset:1".to_owned(),
            file: "demo/manifests/demo-v1.0.0.yaml".to_owned(),
            size: 16,
            hold: false,
        };
        let bytes = b"kind: Service\n";
        let version: semver::Version = "1.1.0".parse().expect("version");
        let commit = CommitInfo {
            sha: "c".repeat(40),
            verified: true,
            committed_at: jiff::Timestamp::now(),
        };
        let upstream = Upstream {
            version: &version,
            tag: "v1.1.0",
            commit: &commit,
            digest: format!("sha256:{}", sha256_hex(bytes)),
            digest_kind: DigestKind::Asset,
            source_ref: "release-asset:2".to_owned(),
            bytes,
            release_url: None,
            notes: &[],
        };
        let changeset = build(
            root,
            &component,
            Some(&previous),
            &upstream,
            &BuildOptions {
                tool_version: "0.1.0",
                lock_dir: "revendor/locks",
                base: "a".repeat(40).as_str(),
                allow_crd_removal: false,
            },
        )
        .expect("build");
        apply(root, &changeset).expect("apply");
        let pins = std::fs::read_to_string(root.join("demo/pins.yaml")).expect("pins");
        assert!(pins.contains("app.kubernetes.io/version: 1.1.0"));
        assert!(pins.contains("admission-webhook:v1.1.0"));
        assert!(!pins.contains("1.0.0"));
    }

    #[test]
    fn refuses_crd_removals_without_an_override() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::create_dir_all(root.join("demo/manifests")).expect("dirs");
        let old = b"kind: CustomResourceDefinition\nmetadata:\n  name: demo.example.com\n---\nkind: Service\n";
        std::fs::write(root.join("demo/manifests/demo-v1.0.0.yaml"), old).expect("write");
        std::fs::write(
            root.join("demo/kustomization.yaml"),
            b"resources:\n  - ./manifests/demo-v1.0.0.yaml\n",
        )
        .expect("reference");
        let previous = Lock {
            format: LOCK_FORMAT,
            tool_version: "0.1.0".to_owned(),
            name: "demo".to_owned(),
            version: "1.0.0".to_owned(),
            tag: "v1.0.0".to_owned(),
            commit: "a".repeat(40),
            verified: true,
            digest: format!("sha256:{}", sha256_hex(old)),
            digest_kind: DigestKind::Asset,
            source_ref: "release-asset:1".to_owned(),
            file: "demo/manifests/demo-v1.0.0.yaml".to_owned(),
            size: old.len() as u64,
            hold: false,
        };
        let bytes = b"kind: Service\n";
        let version: semver::Version = "1.1.0".parse().expect("version");
        let commit = CommitInfo {
            sha: "c".repeat(40),
            verified: true,
            committed_at: jiff::Timestamp::now(),
        };
        let upstream = Upstream {
            version: &version,
            tag: "v1.1.0",
            commit: &commit,
            digest: format!("sha256:{}", sha256_hex(bytes)),
            digest_kind: DigestKind::Asset,
            source_ref: "release-asset:2".to_owned(),
            bytes,
            release_url: None,
            notes: &[],
        };
        let refused = build(
            root,
            &component(),
            Some(&previous),
            &upstream,
            &BuildOptions {
                tool_version: "0.1.0",
                lock_dir: "revendor/locks",
                base: "a".repeat(40).as_str(),
                allow_crd_removal: false,
            },
        );
        assert!(matches!(refused, Err(CoreError::Refused { .. })));
        let allowed = build(
            root,
            &component(),
            Some(&previous),
            &upstream,
            &BuildOptions {
                tool_version: "0.1.0",
                lock_dir: "revendor/locks",
                base: "a".repeat(40).as_str(),
                allow_crd_removal: true,
            },
        )
        .expect("override allows the removal");
        assert_eq!(allowed.summary.crds_removed, vec!["demo.example.com"]);
    }

    #[test]
    fn builds_and_applies_a_change_set() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::create_dir_all(root.join("demo/manifests")).expect("dir");
        std::fs::create_dir_all(root.join("demo")).expect("dir");
        std::fs::write(
            root.join("demo/manifests/demo-v1.0.0.yaml"),
            b"kind: Deployment\nmetadata:\n  name: demo\n",
        )
        .expect("write");
        std::fs::write(
            root.join("demo/kustomization.yaml"),
            b"resources:\n  - ./manifests/demo-v1.0.0.yaml\n",
        )
        .expect("write");
        let previous = Lock {
            format: LOCK_FORMAT,
            tool_version: "0.1.0".to_owned(),
            name: "demo".to_owned(),
            version: "1.0.0".to_owned(),
            tag: "v1.0.0".to_owned(),
            commit: "a".repeat(40),
            verified: true,
            digest: format!("sha256:{}", "b".repeat(64)),
            digest_kind: DigestKind::Asset,
            source_ref: "release-asset:1".to_owned(),
            file: "demo/manifests/demo-v1.0.0.yaml".to_owned(),
            size: 10,
            hold: false,
        };
        let bytes = b"kind: Deployment\nmetadata:\n  name: demo\n  labels:\n    version: 1.1.0\n";
        let version: semver::Version = "1.1.0".parse().expect("version");
        let commit = CommitInfo {
            sha: "c".repeat(40),
            verified: true,
            committed_at: jiff::Timestamp::now(),
        };
        let upstream = Upstream {
            version: &version,
            tag: "v1.1.0",
            commit: &commit,
            digest: format!("sha256:{}", sha256_hex(bytes)),
            digest_kind: DigestKind::Asset,
            source_ref: "release-asset:2".to_owned(),
            bytes,
            release_url: None,
            notes: &[],
        };
        let changeset = build(
            root,
            &component(),
            Some(&previous),
            &upstream,
            &BuildOptions {
                tool_version: "0.1.0",
                lock_dir: "revendor/locks",
                base: "a".repeat(40).as_str(),
                allow_crd_removal: false,
            },
        )
        .expect("build");
        assert_eq!(changeset.commit_title, "demo: Update to v1.1.0");
        let json = serde_json::to_string(&changeset).expect("json");
        let decoded: ChangeSet = serde_json::from_str(&json).expect("json");
        apply(root, &decoded).expect("apply");
        assert!(root.join("demo/manifests/demo-v1.1.0.yaml").exists());
        assert!(!root.join("demo/manifests/demo-v1.0.0.yaml").exists());
        let reference =
            std::fs::read_to_string(root.join("demo/kustomization.yaml")).expect("read");
        assert!(reference.contains("demo-v1.1.0.yaml"));
        assert!(root.join("revendor/locks/demo.toml").exists());
    }

    #[test]
    fn truncates_release_notes_to_the_pr_limit() {
        let prefix = "p".repeat(1_000);
        let suffix = "s".repeat(1_000);
        let notes = "n".repeat(PR_BODY_LIMIT);
        let body = assemble_body(&prefix, &notes, &suffix);
        assert!(body.chars().count() <= PR_BODY_LIMIT);
        assert!(body.contains("truncated"));
    }

    #[test]
    fn strips_release_note_html_comments() {
        let sanitized =
            sanitize_release_note("Fixes #12, pings @team and <b>bold</b>\n<!-- 1.28 -->\nkept");
        assert!(!sanitized.contains("<!--"));
        assert!(!sanitized.contains("<b>"));
        assert!(sanitized.contains("kept"));
        assert!(sanitized.contains("&#35;12"));
        assert!(sanitized.contains("&#64;team"));
        assert!(!sanitized.contains("&lt;b&gt;"));
    }
}
