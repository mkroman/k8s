//! Candidate readiness checks for a planned update.

use jiff::Timestamp;
use miette::Result;
use revendor_core::catalog::{Component, Preflight, Source};
use revendor_core::release::ReleaseInfo;
use revendor_core::template;
use revendor_core::version::{self, Candidate};
use revendor_core::{CoreError, RepositoryId};
use revendor_fetch::SourceClient;

use crate::context::Context;

/// Whether a candidate release satisfies every readiness requirement.
pub(super) enum Readiness {
    /// The candidate may be planned now.
    Ready,
    /// The candidate is listed but not ready yet, with the reason why.
    NotReady(String),
}

/// Checks whether a candidate release is ready to be planned.
///
/// # Errors
///
/// Returns an error when parsing catalog durations, resolving a commit or
/// checking a preflight tag fails.
pub(super) async fn readiness(
    context: &Context,
    source: &dyn SourceClient,
    repository: &RepositoryId,
    component: &Component,
    releases: &[ReleaseInfo],
    candidate: &Candidate,
    now: Timestamp,
) -> Result<Readiness> {
    use miette::IntoDiagnostic as _;

    let min_age = component
        .min_age_secs(&context.catalog.settings)
        .into_diagnostic()?;
    let ready_after = version::parse_duration(&context.catalog.settings.ready_after)
        .map_err(CoreError::from)
        .into_diagnostic()?;
    let Some(release) = releases.iter().find(|release| release.tag == candidate.tag) else {
        return Ok(Readiness::NotReady(format!(
            "release {} is no longer listed",
            candidate.tag
        )));
    };
    if min_age > 0 {
        let Some(published) = release.published_at else {
            return Ok(Readiness::NotReady(
                "release has no publication time".to_owned(),
            ));
        };
        if now.as_second() - published.as_second() < min_age {
            return Ok(Readiness::NotReady(format!(
                "release is younger than the {min_age}s cooldown"
            )));
        }
    }
    match &component.source {
        Source::ReleaseAsset { asset } => {
            let version = candidate.version.to_string();
            let asset = template::render(asset, &version, &version);
            let Some(info) = release.assets.iter().find(|item| item.name == asset) else {
                return Ok(Readiness::NotReady(format!(
                    "release {} has no {asset} yet",
                    release.tag
                )));
            };
            if info.digest.is_none() {
                return Ok(Readiness::NotReady(format!("{asset} has no digest yet")));
            }
            let Some(created) = info.created_at else {
                return Ok(Readiness::NotReady(format!("{asset} has no upload time")));
            };
            if now.as_second() - created.as_second() < ready_after {
                return Ok(Readiness::NotReady(format!(
                    "{asset} was uploaded less than {ready_after}s ago"
                )));
            }
        }
        Source::GitFile { .. } => {
            let commit = source
                .resolve_commit(repository, &candidate.tag)
                .await
                .into_diagnostic()?;
            if now.as_second() - commit.committed_at.as_second() < ready_after {
                return Ok(Readiness::NotReady(format!(
                    "{} was committed less than {ready_after}s ago",
                    candidate.tag
                )));
            }
        }
    }
    if let Some(Preflight::QuayTag { repository, tag }) = &component.preflight {
        let version = candidate.version.to_string();
        let tag = template::render(tag, &version, &version);
        if !context
            .client
            .quay_tag_exists(repository, &tag)
            .await
            .into_diagnostic()?
        {
            return Ok(Readiness::NotReady(format!(
                "quay tag {repository}:{tag} does not exist"
            )));
        }
    }
    Ok(Readiness::Ready)
}
