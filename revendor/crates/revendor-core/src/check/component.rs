//! Checks for one component's lock, file, source, references and owned globs.

use std::path::Path;

use super::CheckIssue;
use super::edit::check_edit;
use super::files::list_pattern;
use crate::catalog::Component;
use crate::digest::{git_blob_sha1, sha256_hex};
use crate::lock::{DigestKind, Lock};
use crate::path::{basename, glob_match, read_bytes, read_text};

/// Checks a component against its lock and the worktree.
pub(super) fn check_component(
    root: &Path,
    component: &Component,
    lock: &Lock,
    issues: &mut Vec<CheckIssue>,
) {
    let name = component.name.as_str();
    check_identity(name, component, lock, issues);
    check_file(root, name, lock, issues);
    check_references(root, name, component, lock, issues);
    for edit in &component.edits {
        check_edit(root, name, lock, edit, issues);
    }
    check_owned(root, name, component, lock, issues);
}

/// Checks the file name, tag and source kind recorded in the lock.
fn check_identity(name: &str, component: &Component, lock: &Lock, issues: &mut Vec<CheckIssue>) {
    let expected_file = component.file_for(&lock.version);
    if lock.file != expected_file {
        issues.push(CheckIssue::new(
            Some(name),
            format!(
                "lock records {} but the catalog renders {expected_file}",
                lock.file
            ),
        ));
    }
    let expected_tag = format!("{}{}", component.tag_prefix, lock.version);
    if lock.tag != expected_tag {
        issues.push(CheckIssue::new(
            Some(name),
            format!(
                "lock records tag {} but the catalog expects {expected_tag}",
                lock.tag
            ),
        ));
    }
    let source_kind_matches = match lock.digest_kind {
        DigestKind::Asset | DigestKind::Computed => lock.source_ref.starts_with("release-asset:"),
        DigestKind::GitBlob => lock.source_ref.starts_with("git-blob:"),
    };
    if !source_kind_matches {
        issues.push(CheckIssue::new(
            Some(name),
            format!(
                "source {:?} does not match digest kind {:?}",
                lock.source_ref, lock.digest_kind
            ),
        ));
    }
}

/// Checks the locked file's digest, size and Git blob id.
fn check_file(root: &Path, name: &str, lock: &Lock, issues: &mut Vec<CheckIssue>) {
    match read_bytes(root, &lock.file) {
        Ok(bytes) => {
            let digest = format!("sha256:{}", sha256_hex(&bytes));
            if digest != lock.digest {
                issues.push(CheckIssue::new(
                    Some(name),
                    format!(
                        "{} hashes to {digest}, lock records {}",
                        lock.file, lock.digest
                    ),
                ));
            }
            if bytes.len() as u64 != lock.size {
                issues.push(CheckIssue::new(
                    Some(name),
                    format!(
                        "{} is {} bytes, lock records {}",
                        lock.file,
                        bytes.len(),
                        lock.size
                    ),
                ));
            }
            if lock.digest_kind == DigestKind::GitBlob {
                let actual = git_blob_sha1(&bytes);
                if lock.source_ref.strip_prefix("git-blob:") != Some(actual.as_str()) {
                    issues.push(CheckIssue::new(
                        Some(name),
                        format!(
                            "{} has git blob {actual}, lock records {}",
                            lock.file, lock.source_ref
                        ),
                    ));
                }
            }
        }
        Err(error) => issues.push(CheckIssue::new(Some(name), error.to_string())),
    }
}

/// Checks that every reference names the locked file exactly once.
fn check_references(
    root: &Path,
    name: &str,
    component: &Component,
    lock: &Lock,
    issues: &mut Vec<CheckIssue>,
) {
    let old_name = basename(&lock.file);
    for reference in &component.references {
        match read_text(root, reference) {
            Ok(content) => {
                let found = content.matches(old_name).count();
                if found != 1 {
                    issues.push(CheckIssue::new(
                        Some(name),
                        format!("{reference} contains {old_name:?} {found} times, expected once"),
                    ));
                }
            }
            Err(error) => issues.push(CheckIssue::new(Some(name), error.to_string())),
        }
    }
}

/// Checks owned globs for stray files.
fn check_owned(
    root: &Path,
    name: &str,
    component: &Component,
    lock: &Lock,
    issues: &mut Vec<CheckIssue>,
) {
    for pattern in &component.owned {
        match list_pattern(root, pattern) {
            Ok(files) => {
                for file in files {
                    if file != lock.file {
                        issues.push(CheckIssue::new(
                            Some(name),
                            format!("{file} matches {pattern:?} but is not the locked file"),
                        ));
                    }
                }
                if let Some((_, file_pattern)) = pattern.rsplit_once('/')
                    && !glob_match(file_pattern, basename(&lock.file))
                {
                    issues.push(CheckIssue::new(
                        Some(name),
                        format!("{} does not match the owned pattern {pattern}", lock.file),
                    ));
                }
            }
            Err(error) => issues.push(CheckIssue::new(Some(name), error.to_string())),
        }
    }
}
