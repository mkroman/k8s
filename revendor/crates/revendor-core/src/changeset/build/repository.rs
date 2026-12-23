//! The upstream artifact and the repository state a change set is built from.
//!
//! The digest, catalog assertions, inline edits and reference rewrites are all
//! checked here before a single byte is written. [`stage`] collects the writes
//! and deletes in apply order; [`crate::changeset::apply`] performs them.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use semver::Version;

use crate::catalog::{Component, ComponentError};
use crate::changeset::ChangeSetError;
use crate::changeset::model::{EditChange, FileChange};
use crate::digest;
use crate::error::{CoreError, Result};
use crate::lock::{DigestKind, Lock};
use crate::path;
use crate::release::{CommitInfo, ReleaseNote};
use crate::template;

/// A read-through view of the repository with staged changes overlaid.
///
/// A group is planned against one base while later members see the writes of
/// earlier members. Nothing touches the worktree until the composed change set
/// is applied.
pub(super) struct Overlay<'repository> {
    root: &'repository Path,
    entries: BTreeMap<String, Option<Vec<u8>>>,
}

impl<'repository> Overlay<'repository> {
    pub(super) const fn new(root: &'repository Path) -> Self {
        Self {
            root,
            entries: BTreeMap::new(),
        }
    }

    fn read_bytes(&self, relative: &str) -> Result<Vec<u8>> {
        if let Some(entry) = self.entries.get(relative) {
            return match entry {
                Some(bytes) => Ok(bytes.clone()),
                None => Err(CoreError::Read {
                    path: path::safe_join(self.root, relative)?,
                    source: std::io::Error::from(std::io::ErrorKind::NotFound),
                }),
            };
        }
        path::read_bytes(self.root, relative)
    }

    fn read_text(&self, relative: &str) -> Result<String> {
        String::from_utf8(self.read_bytes(relative)?).map_err(|source| CoreError::Read {
            path: self.root.join(relative),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, source),
        })
    }

    pub(super) fn apply(&mut self, staged: &Staged) -> Result<()> {
        for change in &staged.writes {
            if let FileChange::Write { path, .. } = change {
                self.entries.insert(path.clone(), Some(change.decode()?));
            }
        }
        for change in &staged.deletes {
            self.entries.insert(change.path().to_owned(), None);
        }
        Ok(())
    }

    pub(super) fn write(&mut self, path: &str, bytes: &[u8]) {
        self.entries.insert(path.to_owned(), Some(bytes.to_vec()));
    }

    pub(super) fn changes(&self) -> Result<Vec<FileChange>> {
        let mut changes = Vec::new();
        for (entry_path, entry) in &self.entries {
            let full = path::safe_join(self.root, entry_path)?;
            let current = match fs::read(&full) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(source) => return Err(CoreError::Read { path: full, source }),
            };
            match (entry, current) {
                (Some(bytes), Some(existing)) if bytes == &existing => {}
                (Some(bytes), _) => changes.push(FileChange::write(entry_path, bytes)),
                (None, Some(existing)) => changes.push(FileChange::Delete {
                    path: entry_path.clone(),
                    sha256: format!("sha256:{}", digest::sha256_hex(&existing)),
                }),
                (None, None) => {}
            }
        }
        Ok(changes)
    }
}

/// The upstream artifact selected for an update.
#[derive(Debug, Clone)]
pub struct Upstream<'release> {
    /// Target semantic version.
    pub version: &'release Version,
    /// Upstream tag.
    pub tag: &'release str,
    /// Commit the tag resolved to.
    pub commit: &'release CommitInfo,
    /// Digest of the downloaded bytes.
    pub digest: String,
    /// Where the digest came from.
    pub digest_kind: DigestKind,
    /// Immutable upstream reference.
    pub source_ref: String,
    /// Downloaded bytes.
    pub bytes: &'release [u8],
    /// Release URL.
    pub release_url: Option<String>,
    /// Release notes for the versions being updated through.
    pub notes: &'release [ReleaseNote],
    /// Pre-rendered release-note bodies, parallel to `notes`.
    pub rendered_notes: &'release [Option<String>],
}

/// Repository state captured while staging a change set.
pub(super) struct Staged {
    /// Version recorded by the previous lock, when there is one.
    pub(super) previous_version: Option<String>,
    /// Contents of the previous vendored file, when it could be read.
    pub(super) previous_bytes: Option<Vec<u8>>,
    /// Path of the new vendored file.
    pub(super) file: String,
    /// Manifest, edit and reference writes, in apply order.
    pub(super) writes: Vec<FileChange>,
    /// Catalog-configured edits applied to hand-written files.
    pub(super) edits: Vec<EditChange>,
    /// Files to delete after every write has succeeded.
    pub(super) deletes: Vec<FileChange>,
}

/// Verifies the upstream artifact and stages the repository changes.
pub(super) fn stage(
    view: &Overlay<'_>,
    component: &Component,
    previous: Option<&Lock>,
    upstream: &Upstream<'_>,
) -> Result<Staged> {
    let version = upstream.version.to_string();
    verify_digest(component, upstream)?;

    let previous_version = previous.map(|lock| lock.version.clone());
    let previous_file = previous.map(|lock| lock.file.clone());
    let previous_bytes = previous.and_then(|lock| view.read_bytes(&lock.file).ok());
    let file = component.file_for(&version);
    let current_version = previous_version.as_deref().unwrap_or(&version);

    check_assertions(component, upstream, current_version, &version)?;

    let mut writes = Vec::new();
    let file_changed = previous_bytes.as_deref() != Some(upstream.bytes)
        || previous_file.as_deref() != Some(file.as_str());
    if file_changed {
        writes.push(FileChange::write(&file, upstream.bytes));
    }
    let edits = apply_edits(view, component, current_version, &version, &mut writes)?;
    if let Some(previous_file) = &previous_file
        && previous_file != &file
    {
        rewrite_references(view, component, previous_file, &file, &mut writes)?;
    }

    let deletes = match previous {
        Some(lock) if lock.file != file => vec![FileChange::Delete {
            path: lock.file.clone(),
            sha256: format!("sha256:{}", lock.digest_hex()),
        }],
        _ => Vec::new(),
    };

    Ok(Staged {
        previous_version,
        previous_bytes,
        file,
        writes,
        edits,
        deletes,
    })
}

fn verify_digest(component: &Component, upstream: &Upstream<'_>) -> Result<()> {
    let actual = format!("sha256:{}", digest::sha256_hex(upstream.bytes));
    if actual != upstream.digest {
        return Err(ChangeSetError::DigestMismatch {
            component: component.name.clone(),
            actual,
            expected: upstream.digest.clone(),
        }
        .into());
    }
    Ok(())
}

fn check_assertions(
    component: &Component,
    upstream: &Upstream<'_>,
    current_version: &str,
    version: &str,
) -> Result<()> {
    for assertion in &component.assertions {
        let text = template::render(&assertion.text, current_version, version);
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
    Ok(())
}

fn apply_edits(
    view: &Overlay<'_>,
    component: &Component,
    current_version: &str,
    version: &str,
    writes: &mut Vec<FileChange>,
) -> Result<Vec<EditChange>> {
    let mut edited: BTreeMap<String, String> = BTreeMap::new();
    let mut changes = Vec::with_capacity(component.edits.len());
    for edit in &component.edits {
        let content = match edited.get(&edit.path) {
            Some(content) => content.clone(),
            None => view.read_text(&edit.path)?,
        };
        let find = template::render(&edit.find, current_version, version);
        let replace = template::render(&edit.replace, current_version, version);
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
        changes.push(EditChange {
            path: edit.path.clone(),
            find,
            replace,
            count: edit.count,
        });
    }
    for (path, content) in &edited {
        let original = view.read_text(path)?;
        if &original != content {
            writes.push(FileChange::write(path, content.as_bytes()));
        }
    }
    Ok(changes)
}

fn rewrite_references(
    view: &Overlay<'_>,
    component: &Component,
    previous_file: &str,
    file: &str,
    writes: &mut Vec<FileChange>,
) -> Result<()> {
    let old_name = path::basename(previous_file);
    let new_name = path::basename(file);
    for reference in &component.references {
        let content = view.read_text(reference)?;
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
    Ok(())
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
