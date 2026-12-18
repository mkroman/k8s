//! Applying a change set to a worktree.

use std::path::Path;

use super::ChangeSetError;
use super::model::{ChangeSet, FileChange};
use crate::digest;
use crate::error::Result;
use crate::path;

/// Applies a change set to a worktree.
///
/// Writes happen first, deletes last, so a crash leaves either the old file or
/// the new one in place, never a reference to a file that does not exist.
///
/// # Errors
///
/// Returns an error when a payload is not valid base64, when its decoded length
/// does not match the recorded size, when bytes do not match their recorded
/// digest, or when a file cannot be written or deleted.
pub fn apply(root: &Path, changeset: &ChangeSet) -> Result<()> {
    let mut deletes = Vec::new();
    for change in &changeset.files {
        match change {
            FileChange::Write {
                path, sha256, size, ..
            } => {
                let bytes = change.decode()?;
                let actual_size = bytes.len() as u64;
                if actual_size != *size {
                    return Err(ChangeSetError::PayloadSize {
                        component: changeset.unit.name.clone(),
                        path: path.clone(),
                        actual: actual_size,
                        expected: *size,
                    }
                    .into());
                }
                let actual = digest::sha256_hex(&bytes);
                if &actual != sha256 {
                    return Err(ChangeSetError::PayloadDigest {
                        component: changeset.unit.name.clone(),
                        path: path.clone(),
                        actual,
                    }
                    .into());
                }
                path::write_file(root, path, &bytes)?;
                let written = path::read_bytes(root, path)?;
                if digest::sha256_hex(&written) != *sha256 {
                    return Err(ChangeSetError::WriteVerification {
                        component: changeset.unit.name.clone(),
                        path: path.clone(),
                    }
                    .into());
                }
            }
            FileChange::Delete { path, .. } => deletes.push(path.clone()),
        }
    }
    for path in deletes {
        path::delete_file(root, &path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::changeset::model::FileChange;
    use crate::changeset::{CHANGESET_FORMAT, ChangeSet, ChangeSetError, Unit, Update};
    use crate::digest;
    use crate::error::CoreError;
    use crate::lock::DigestKind;
    use crate::summary::Summary;

    fn changeset(files: Vec<FileChange>) -> ChangeSet {
        ChangeSet {
            format: CHANGESET_FORMAT,
            tool_version: "0.1.0".to_owned(),
            unit: Unit::component("demo"),
            base: "b".repeat(40),
            updates: vec![Update {
                component: "demo".to_owned(),
                version: "1.1.0".to_owned(),
                previous_version: Some("1.0.0".to_owned()),
                tag: "v1.1.0".to_owned(),
                commit: "a".repeat(40),
                verified: true,
                digest: format!("sha256:{}", digest::sha256_hex(b"new contents\n")),
                digest_kind: DigestKind::Asset,
                source_ref: "release-asset:1".to_owned(),
                file: "demo/manifests/demo-v1.1.0.yaml".to_owned(),
                release_url: None,
                release_notes: Vec::new(),
                summary: Summary::default(),
            }],
            files,
            commit_title: "demo: Update to v1.1.0".to_owned(),
            pr_title: "demo: Update to v1.1.0".to_owned(),
            pr_body: String::new(),
        }
    }

    #[test]
    fn rejects_payload_size_mismatch() {
        let directory = tempfile::tempdir().expect("temp dir");
        let bytes = b"new contents\n";
        let content_base64: String = {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(bytes)
        };
        let change = FileChange::Write {
            path: "demo/manifests/demo-v1.1.0.yaml".to_owned(),
            sha256: digest::sha256_hex(bytes),
            size: bytes.len() as u64 + 1,
            content_base64,
        };
        let error = super::apply(directory.path(), &changeset(vec![change]))
            .expect_err("size mismatch is rejected");
        assert!(
            matches!(
                &error,
                CoreError::ChangeSet(ChangeSetError::PayloadSize {
                    actual,
                    expected,
                    ..
                }) if *actual == bytes.len() as u64 && *expected == bytes.len() as u64 + 1
            ),
            "expected a payload size mismatch, got {error:?}"
        );
        assert!(
            !directory
                .path()
                .join("demo/manifests/demo-v1.1.0.yaml")
                .exists(),
            "the file must not be written when payload validation fails"
        );
    }
}
