//! Lock construction and change set assembly.
//!
//! [`BuildOptions`] holds the settings shared by every change set in a run.
//! [`assemble`] combines them with the staged repository changes and the
//! upstream metadata, applies the CRD-removal guard, and renders the pull
//! request body.

use super::repository::{Staged, Upstream};
use crate::catalog::Component;
use crate::changeset::ChangeSetError;
use crate::changeset::model::{CHANGESET_FORMAT, ChangeSet, FileChange};
use crate::changeset::pr;
use crate::error::Result;
use crate::lock::{LOCK_FORMAT, Lock};
use crate::summary;

/// Settings shared by every change set built in one run.
#[derive(Debug, Clone, Copy, Default)]
pub struct BuildOptions<'catalog> {
    /// Version of `revendor` writing the change set.
    pub tool_version: &'catalog str,
    /// Directory holding the per-component lock files.
    pub lock_dir: &'catalog str,
    /// Default-branch commit the plan is based on.
    pub base: &'catalog str,
    /// Whether a release that removes CRDs may proceed.
    pub allow_crd_removal: bool,
}

/// Builds the lock and change set from the staged repository changes.
pub(super) fn assemble(
    component: &Component,
    previous: Option<&Lock>,
    upstream: &Upstream<'_>,
    options: &BuildOptions<'_>,
    staged: Staged,
) -> Result<ChangeSet> {
    let version = upstream.version.to_string();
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
        file: staged.file.clone(),
        size: upstream.bytes.len() as u64,
        hold: previous.is_some_and(|lock| lock.hold),
    };
    let lock_path = Lock::path_for(options.lock_dir, &component.name);
    let mut files = staged.writes;
    files.push(FileChange::write(&lock_path, lock.to_toml()?.as_bytes()));
    files.extend(staged.deletes);

    let summary = summary::summarize(
        staged.previous_bytes.as_deref().unwrap_or_default(),
        upstream.bytes,
    );
    if !summary.crds_removed.is_empty() && !options.allow_crd_removal {
        return Err(ChangeSetError::CrdsRemoved {
            component: component.name.clone(),
            crds: summary.crds_removed,
        }
        .into());
    }
    let title = component.title_for(&version);
    let mut changeset = ChangeSet {
        format: CHANGESET_FORMAT,
        tool_version: options.tool_version.to_owned(),
        component: component.name.clone(),
        version,
        previous_version: staged.previous_version,
        tag: upstream.tag.to_owned(),
        commit: upstream.commit.sha.clone(),
        verified: upstream.commit.verified,
        digest: upstream.digest.clone(),
        digest_kind: upstream.digest_kind,
        source_ref: upstream.source_ref.clone(),
        file: staged.file,
        base: options.base.to_owned(),
        release_url: upstream.release_url.clone(),
        release_notes: upstream.notes.to_vec(),
        files,
        summary,
        commit_title: title.clone(),
        pr_title: title,
        pr_body: String::new(),
    };
    changeset.pr_body = pr::render_pr_body(&changeset, component, upstream.rendered_notes);
    Ok(changeset)
}
