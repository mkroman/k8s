//! Applying a change set to a worktree.

use std::path::Path;

use base64::Engine as _;

use super::ChangeSetError;
use super::model::{ChangeSet, FileChange};
use crate::digest::sha256_hex;
use crate::error::Result;
use crate::path::{delete_file, read_bytes, write_file};

/// Applies a change set to a worktree.
///
/// Writes happen first, deletes last, so a crash leaves either the old file or
/// the new one in place, never a reference to a file that does not exist.
///
/// # Errors
///
/// Returns an error when a payload is not valid base64, when written bytes do
/// not match their recorded digest, or when a file cannot be written or
/// deleted.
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
                    .map_err(|error| ChangeSetError::Base64 {
                        context: path.clone(),
                        error,
                    })?;
                let actual = sha256_hex(&bytes);
                if &actual != sha256 {
                    return Err(ChangeSetError::PayloadDigest {
                        component: changeset.component.clone(),
                        path: path.clone(),
                        actual,
                    }
                    .into());
                }
                write_file(root, path, &bytes)?;
                let written = read_bytes(root, path)?;
                if sha256_hex(&written) != *sha256 {
                    return Err(ChangeSetError::WriteVerification {
                        component: changeset.component.clone(),
                        path: path.clone(),
                    }
                    .into());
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
