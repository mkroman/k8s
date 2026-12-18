//! Release-note collection for an update pull request.

use std::collections::BTreeSet;

use revendor_core::catalog::Component;
use revendor_core::changeset::{self, PreparedReleaseNote};
use revendor_core::release::{ReleaseInfo, ReleaseNote};
use revendor_core::version;
use semver::Version;

use crate::context::Context;

/// Release notes selected for an update and their rendered bodies.
#[derive(Debug, Default)]
pub(in crate::commands) struct CollectedReleaseNotes {
    /// Release notes between the locked and target version.
    pub(in crate::commands) notes: Vec<ReleaseNote>,
    /// Rendered release-note bodies, parallel to `notes`.
    pub(in crate::commands) rendered_notes: Vec<Option<String>>,
}

/// A release selected for inclusion in an update's notes.
struct SelectedRelease {
    version: Version,
    release: ReleaseInfo,
}

/// Collects release notes between the current and target versions.
///
/// Upstream failures are reported as warnings and produce no notes.
#[must_use]
pub(in crate::commands) async fn release_notes(
    context: &Context,
    component: &Component,
    current: Option<&Version>,
    target: &Version,
) -> CollectedReleaseNotes {
    let (source, repository) = match (context.source(component), Context::repository(component)) {
        (Ok(source), Ok(repository)) => (source, repository),
        (Err(error), _) | (_, Err(error)) => {
            eprintln!("warning: could not fetch release notes: {error}");
            return CollectedReleaseNotes::default();
        }
    };
    let releases = match source
        .releases(&repository, context.catalog.settings.release_pages)
        .await
    {
        Ok(releases) => releases,
        Err(error) => {
            eprintln!("warning: could not fetch release notes: {error}");
            return CollectedReleaseNotes::default();
        }
    };
    let mut selected: Vec<SelectedRelease> = releases
        .into_iter()
        .filter(|release| !release.draft && !release.prerelease)
        .filter_map(|release| {
            let version = version::parse_tag(&release.tag, &component.tag_prefix)?;
            if &version > target {
                return None;
            }
            if current.is_some_and(|current| &version <= current) {
                return None;
            }
            Some(SelectedRelease { version, release })
        })
        .collect();
    if !selected.iter().any(|selected| &selected.version == target) {
        let tag = format!("{}{target}", component.tag_prefix);
        if let Ok(release) = source.release(&repository, &tag).await
            && let Some(version) = version::parse_tag(&release.tag, &component.tag_prefix)
        {
            selected.push(SelectedRelease { version, release });
        }
    }
    selected.sort_by(|left, right| right.version.cmp(&left.version));
    let mut notes: Vec<ReleaseNote> = Vec::with_capacity(selected.len());
    let mut prepared: Vec<Option<PreparedReleaseNote>> = Vec::with_capacity(selected.len());
    let mut issue_numbers: BTreeSet<u64> = BTreeSet::new();
    for SelectedRelease { version, release } in selected {
        let body = release.body.filter(|body| !body.trim().is_empty());
        let prepared_note = body.as_deref().map(|body| {
            let prepared = changeset::prepare_release_note_body(body, &component.repository);
            issue_numbers.extend(prepared.issues().iter().copied());
            prepared
        });
        let url = format!(
            "https://github.com/{}/releases/tag/{}",
            component.repository, release.tag
        );
        notes.push(ReleaseNote {
            version: version.to_string(),
            tag: release.tag,
            url,
            body,
        });
        prepared.push(prepared_note);
    }
    let verified_issues: BTreeSet<u64> = if issue_numbers.is_empty() {
        BTreeSet::new()
    } else {
        match source
            .existing_issue_numbers(&repository, &issue_numbers)
            .await
        {
            Ok(existing) => existing,
            Err(error) => {
                eprintln!("warning: could not verify release-note issue references: {error}");
                BTreeSet::new()
            }
        }
    };
    let rendered_notes: Vec<Option<String>> = prepared
        .into_iter()
        .map(|prepared| {
            prepared.map(|prepared| prepared.finish(&component.repository, &verified_issues))
        })
        .collect();
    CollectedReleaseNotes {
        notes,
        rendered_notes,
    }
}
