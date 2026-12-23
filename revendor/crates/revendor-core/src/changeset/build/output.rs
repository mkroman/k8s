//! Lock construction and change set assembly.
//!
//! [`BuildOptions`] holds the settings shared by every change set in a run.
//! [`prepare`] validates one component update and builds its lock; [`assemble`]
//! combines prepared updates into one publication unit and renders the pull
//! request body.

use std::collections::BTreeSet;

use super::repository::{Overlay, Staged, Upstream};
use crate::catalog::Component;
use crate::changeset::ChangeSetError;
use crate::changeset::model::{CHANGESET_FORMAT, ChangeSet, FileChange, Unit, UnitKind, Update};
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

/// One validated component update ready to be combined into a change set.
pub(crate) struct Prepared {
    pub(crate) update: Update,
    pub(crate) rendered_notes: Vec<Option<String>>,
}

/// Validates one update, builds its lock, and stages it into `overlay`.
pub(super) fn prepare(
    component: &Component,
    previous: Option<&Lock>,
    upstream: &Upstream<'_>,
    options: &BuildOptions<'_>,
    staged: &Staged,
    overlay: &mut Overlay<'_>,
) -> Result<Prepared> {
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

    let lock_path = Lock::path_for(options.lock_dir, &component.name);
    let lock_toml = lock.to_toml()?;
    overlay.apply(staged)?;
    overlay.write(&lock_path, lock_toml.as_bytes());

    let update = Update {
        component: component.name.clone(),
        version,
        previous_version: staged.previous_version.clone(),
        tag: upstream.tag.to_owned(),
        commit: upstream.commit.sha.clone(),
        verified: upstream.commit.verified,
        digest: upstream.digest.clone(),
        digest_kind: upstream.digest_kind,
        source_ref: upstream.source_ref.clone(),
        file: staged.file.clone(),
        release_url: upstream.release_url.clone(),
        release_notes: upstream.notes.to_vec(),
        summary,
        edits: staged.edits.clone(),
    };
    Ok(Prepared {
        update,
        rendered_notes: upstream.rendered_notes.to_vec(),
    })
}

/// Metadata needed to render one member of a change set.
pub(crate) struct Member<'a> {
    pub(crate) component: &'a Component,
    pub(crate) prepared: &'a Prepared,
}

/// Assembles a complete change set from prepared component updates.
pub(super) fn assemble(
    unit: Unit,
    members: &[Member<'_>],
    options: &BuildOptions<'_>,
    files: Vec<FileChange>,
) -> ChangeSet {
    let updates: Vec<Update> = members
        .iter()
        .map(|member| member.prepared.update.clone())
        .collect();
    let title = title_for(&unit, &updates, members);
    let mut changeset = ChangeSet {
        format: CHANGESET_FORMAT,
        tool_version: options.tool_version.to_owned(),
        unit,
        base: options.base.to_owned(),
        updates,
        files,
        commit_title: title.clone(),
        pr_title: title,
        pr_body: String::new(),
    };
    changeset.pr_body = pr::render_pr_body(&changeset, members);
    changeset
}

fn title_for(unit: &Unit, updates: &[Update], members: &[Member<'_>]) -> String {
    if unit.kind == UnitKind::Component
        && let Some(update) = updates.first()
        && let Some(member) = members.first()
    {
        return member.component.title_for(&update.version);
    }
    let tags: BTreeSet<&str> = updates.iter().map(|update| update.tag.as_str()).collect();
    if tags.len() == 1
        && let Some(tag) = tags.first()
    {
        format!("{}: Update to {tag}", unit.name)
    } else {
        format!("{}: Update dependencies", unit.name)
    }
}
