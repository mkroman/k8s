//! Building a change set from repository state and an upstream artifact.

use std::collections::BTreeMap;
use std::path::Path;

use super::ChangeSetError;
use super::model::{CHANGESET_FORMAT, ChangeSet, FileChange};
use super::pr::render_pr_body;
use crate::catalog::{Component, ComponentError};
use crate::digest::sha256_hex;
use crate::error::Result;
use crate::lock::{DigestKind, LOCK_FORMAT, Lock};
use crate::path::{basename, read_bytes, read_text};
use crate::release::{CommitInfo, ReleaseNote};
use crate::summary::summarize;
use crate::template::render;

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
///
/// # Errors
///
/// Returns an error when the downloaded bytes do not match the recorded digest,
/// when a catalog assertion or edit does not match the repository, when the
/// release removes CRDs without `allow_crd_removal`, or when a file cannot be
/// read.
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
        return Err(ChangeSetError::DigestMismatch {
            component: component.name.clone(),
            actual,
            expected: upstream.digest.clone(),
        }
        .into());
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
            return Err(ChangeSetError::AssertionCount {
                component: component.name.clone(),
                text,
                found,
                expected: assertion.count,
            }
            .into());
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
            return Err(ComponentError::EditMatchCount {
                component: component.name.clone(),
                find,
                path: edit.path.clone(),
                found,
                expected: edit.count,
            }
            .into());
        }
        let updated = content.replace(&find, &replace);
        if updated.matches(&replace).count() < edit.count {
            return Err(ComponentError::EditReplacement {
                component: component.name.clone(),
                find,
                replace,
            }
            .into());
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
                    return Err(ComponentError::ReferenceCount {
                        component: component.name.clone(),
                        reference: reference.clone(),
                        name: old_name.to_owned(),
                        found,
                    }
                    .into());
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
        return Err(ChangeSetError::CrdsRemoved {
            component: component.name.clone(),
            crds: summary.crds_removed.clone(),
        }
        .into());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crate::changeset::apply;
    use crate::error::CoreError;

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
        let error = refused.expect_err("CRD removal is refused");
        assert_eq!(
            error.to_string(),
            "refused demo: the new release removes CRDs (demo.example.com); pass --allow-crd-removal if the stored resources are safe to lose"
        );
        assert!(matches!(
            error,
            CoreError::ChangeSet(ChangeSetError::CrdsRemoved { .. })
        ));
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
}
