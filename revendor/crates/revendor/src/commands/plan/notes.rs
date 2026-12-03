//! Release-note collection for an update pull request.

use revendor_core::catalog::Component;
use revendor_core::release::{ReleaseInfo, ReleaseNote};
use revendor_core::version;

use crate::context::Context;

pub(in crate::commands) async fn release_notes(
    context: &Context,
    component: &Component,
    current: Option<&semver::Version>,
    target: &semver::Version,
) -> Vec<ReleaseNote> {
    let releases = match context
        .client
        .releases(
            &component.repository,
            context.catalog.settings.release_pages,
        )
        .await
    {
        Ok(releases) => releases,
        Err(error) => {
            eprintln!("warning: could not fetch release notes: {error}");
            return Vec::new();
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
        if let Ok(release) = context.client.release(&component.repository, &tag).await
            && let Some(version) = version::parse_tag(&release.tag, &component.tag_prefix)
        {
            selected.push((version, release));
        }
    }
    selected.sort_by(|left, right| right.0.cmp(&left.0));
    selected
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
        .collect()
}
