//! Release-note collection for an update pull request.

use std::collections::BTreeSet;

use revendor_core::catalog::Component;
use revendor_core::changeset::issue_reference_numbers;
use revendor_core::release::{ReleaseInfo, ReleaseNote};
use revendor_core::version;

use crate::context::Context;

/// Release notes selected for an update and the issue numbers verified upstream.
#[derive(Debug, Default)]
pub(in crate::commands) struct CollectedReleaseNotes {
    /// Release notes between the locked and target version.
    pub(in crate::commands) notes: Vec<ReleaseNote>,
    /// Issue or pull request numbers verified to exist in the upstream repository.
    pub(in crate::commands) verified_issues: BTreeSet<u64>,
}

pub(in crate::commands) async fn release_notes(
    context: &Context,
    component: &Component,
    current: Option<&semver::Version>,
    target: &semver::Version,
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
    let mut selected: Vec<(semver::Version, ReleaseInfo)> = releases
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
            Some((version, release))
        })
        .collect();
    if !selected.iter().any(|(version, _)| version == target) {
        let tag = format!("{}{target}", component.tag_prefix);
        if let Ok(release) = source.release(&repository, &tag).await
            && let Some(version) = version::parse_tag(&release.tag, &component.tag_prefix)
        {
            selected.push((version, release));
        }
    }
    selected.sort_by(|left, right| right.0.cmp(&left.0));
    let notes: Vec<ReleaseNote> = selected
        .into_iter()
        .map(|(version, release)| ReleaseNote {
            version: version.to_string(),
            tag: release.tag.clone(),
            url: format!(
                "https://github.com/{}/releases/tag/{}",
                component.repository, release.tag
            ),
            body: release.body.filter(|body| !body.trim().is_empty()),
        })
        .collect();
    let issue_numbers: BTreeSet<u64> = notes
        .iter()
        .filter_map(|note| note.body.as_deref())
        .flat_map(issue_reference_numbers)
        .collect();
    let verified_issues = if issue_numbers.is_empty() {
        BTreeSet::new()
    } else {
        let numbers: Vec<u64> = issue_numbers.iter().copied().collect();
        match source.existing_issue_numbers(&repository, &numbers).await {
            Ok(existing) => existing
                .into_iter()
                .filter(|number| issue_numbers.contains(number))
                .collect(),
            Err(error) => {
                eprintln!("warning: could not verify release-note issue references: {error}");
                BTreeSet::new()
            }
        }
    };
    CollectedReleaseNotes {
        notes,
        verified_issues,
    }
}
