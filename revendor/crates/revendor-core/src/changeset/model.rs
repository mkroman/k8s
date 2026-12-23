//! The change set data model.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::ChangeSetError;
use crate::digest;
use crate::error::Result;
use crate::lock::DigestKind;
use crate::release::ReleaseNote;
use crate::summary::Summary;

/// Schema version of the change set format.
pub const CHANGESET_FORMAT: u32 = 2;

/// Whether a change set updates one component or a configured group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnitKind {
    /// A single standalone component.
    Component,
    /// A configured group of components.
    Group,
}

/// The publication unit a change set belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unit {
    /// Whether this is a component or a group.
    pub kind: UnitKind,
    /// Component or group name.
    pub name: String,
}

impl Unit {
    /// Creates a component unit.
    #[must_use]
    pub fn component(name: &str) -> Self {
        Self {
            kind: UnitKind::Component,
            name: name.to_owned(),
        }
    }

    /// Creates a group unit.
    #[must_use]
    pub fn group(name: &str) -> Self {
        Self {
            kind: UnitKind::Group,
            name: name.to_owned(),
        }
    }

    /// Returns a stable identifier for this unit.
    #[must_use]
    pub fn id(&self) -> String {
        match self.kind {
            UnitKind::Component => self.name.clone(),
            UnitKind::Group => format!("group/{}", self.name),
        }
    }

    /// Returns the branch that receives this unit's updates.
    #[must_use]
    pub fn branch(&self) -> String {
        match self.kind {
            UnitKind::Component => format!("vendor/{}", self.name),
            UnitKind::Group => format!("vendor/group/{}", self.name),
        }
    }
}

/// Renders the hidden target marker used to tell whether an open bot pull
/// request already carries the versions currently being planned.
#[must_use]
pub fn target_marker<'a>(
    unit: &Unit,
    updates: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> String {
    let updates: BTreeMap<&str, &str> = updates.into_iter().collect();
    let rendered = updates
        .into_iter()
        .map(|(component, version)| format!("{component}={version}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "<!-- revendor-target unit={} updates={rendered} -->",
        unit.id()
    )
}

/// One catalog-configured in-place edit applied to a hand-written file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditChange {
    /// Repository-relative path of the edited file.
    pub path: String,
    /// Rendered text that was replaced.
    pub find: String,
    /// Rendered replacement text.
    pub replace: String,
    /// Number of occurrences replaced.
    pub count: usize,
}

/// Metadata for one component update inside a change set.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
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
    /// Structural summary of the manifest change.
    pub summary: Summary,
    /// Catalog-configured edits applied to hand-written files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<EditChange>,
}

/// A fully described update that can be reviewed, applied, or published.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeSet {
    /// Change set schema version.
    pub format: u32,
    /// Version of `revendor` that produced the change set.
    pub tool_version: String,
    /// Component or group this change set updates.
    pub unit: Unit,
    /// Default-branch commit the change set was planned against.
    pub base: String,
    /// Per-component updates included in this change set.
    pub updates: Vec<Update>,
    /// Final file writes and deletes, in crash-safe order.
    pub files: Vec<FileChange>,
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
