//! The change set data model.

use serde::{Deserialize, Serialize};

use super::ChangeSetError;
use crate::digest;
use crate::error::Result;
use crate::lock::DigestKind;
use crate::release::ReleaseNote;
use crate::summary::Summary;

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
        use base64::Engine as _;

        Self::Write {
            path: path.to_owned(),
            sha256: digest::sha256_hex(bytes),
            size: bytes.len() as u64,
            content_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    /// Decodes the contents of a write operation.
    ///
    /// # Errors
    ///
    /// Returns [`ChangeSetError::Base64`] when the payload is not valid base64
    /// and [`ChangeSetError::NoContents`] when this is a delete operation,
    /// which carries no contents.
    pub fn decode(&self) -> Result<Vec<u8>> {
        use base64::Engine as _;

        match self {
            Self::Write {
                path,
                content_base64,
                ..
            } => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(content_base64)
                    .map_err(|error| ChangeSetError::Base64 {
                        context: path.clone(),
                        error,
                    })?;
                Ok(bytes)
            }
            Self::Delete { path, .. } => Err(ChangeSetError::NoContents {
                context: path.clone(),
            }
            .into()),
        }
    }
}
