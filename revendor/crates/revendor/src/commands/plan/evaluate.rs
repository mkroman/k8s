//! Upstream position evaluation for one component.

use jiff::Timestamp;
use miette::IntoDiagnostic as _;
use revendor_core::catalog::{Component, Preflight, Source};
use revendor_core::release::ReleaseInfo;
use revendor_core::template::render;
use revendor_core::version::{self, Candidate};
use revendor_core::{CoreError, RepositoryId};
use revendor_fetch::SourceClient;

use crate::context::Context;

/// One component's upstream position, as reported by `outdated`.
pub(in crate::commands) struct Evaluation {
    /// Component name.
    pub(in crate::commands) component: String,
    /// Currently locked version.
    pub(in crate::commands) current: Option<semver::Version>,
    /// Newest released version.
    pub(in crate::commands) latest: Option<Candidate>,
    /// Newest version allowed by the breaking-change policy.
    pub(in crate::commands) allowed: Option<Candidate>,
    /// Classified status.
    pub(in crate::commands) status: EvaluationStatus,
}

/// Classified upstream position for a component.
pub(in crate::commands) enum EvaluationStatus {
    /// The locked version is the newest release.
    Current,
    /// A ready update exists.
    Update,
    /// The component has no lock.
    Unlocked,
    /// An update exists but is not ready yet.
    NotReady(String),
    /// No allowed update exists.
    Refused,
    /// The lock holds the component.
    Held,
}

impl EvaluationStatus {
    /// Stable label used in tables and JSON.
    pub(in crate::commands) const fn label(&self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Update => "update",
            Self::Unlocked => "unlocked",
            Self::NotReady(_) => "not-ready",
            Self::Refused => "refused",
            Self::Held => "held",
        }
    }
}

/// Whether a candidate release satisfies every readiness requirement.
enum Readiness {
    /// The candidate may be planned now.
    Ready,
    /// The candidate is listed but not ready yet, with the reason why.
    NotReady(String),
}

pub(in crate::commands) async fn evaluate(
    context: &Context,
    component: &Component,
    allow_major: bool,
    now: Timestamp,
) -> miette::Result<Evaluation> {
    let lock = context.lock(&component.name)?;
    let current = lock
        .as_ref()
        .map(|lock| {
            lock.version
                .parse::<semver::Version>()
                .map_err(|error| miette::miette!("{}: {error}", component.name))
        })
        .transpose()?;
    let source = context.source(component).into_diagnostic()?;
    let repository = Context::repository(component).into_diagnostic()?;
    let releases = source
        .releases(&repository, context.catalog.settings.release_pages)
        .await
        .into_diagnostic()?;
    let candidates = version::candidates(&releases, &component.tag_prefix, &component.repository);
    let latest = candidates.first().cloned();

    let Some(current) = current else {
        return Ok(evaluation(
            component,
            None,
            latest,
            None,
            EvaluationStatus::Unlocked,
        ));
    };
    if lock.as_ref().is_some_and(|lock| lock.hold) {
        return Ok(evaluation(
            component,
            Some(current),
            latest,
            None,
            EvaluationStatus::Held,
        ));
    }
    if latest
        .as_ref()
        .is_none_or(|candidate| candidate.version <= current)
    {
        return Ok(evaluation(
            component,
            Some(current),
            latest,
            None,
            EvaluationStatus::Current,
        ));
    }
    let allowed =
        version::latest_allowed(&candidates, &current, component.breaking, allow_major).cloned();
    let Some(allowed) = allowed else {
        return Ok(evaluation(
            component,
            Some(current),
            latest,
            None,
            EvaluationStatus::Refused,
        ));
    };
    let status = match readiness(
        context,
        source.as_ref(),
        &repository,
        component,
        &releases,
        &allowed,
        now,
    )
    .await?
    {
        Readiness::Ready => EvaluationStatus::Update,
        Readiness::NotReady(reason) => EvaluationStatus::NotReady(reason),
    };
    Ok(evaluation(
        component,
        Some(current),
        latest,
        Some(allowed),
        status,
    ))
}

fn evaluation(
    component: &Component,
    current: Option<semver::Version>,
    latest: Option<Candidate>,
    allowed: Option<Candidate>,
    status: EvaluationStatus,
) -> Evaluation {
    Evaluation {
        component: component.name.clone(),
        current,
        latest,
        allowed,
        status,
    }
}

async fn readiness(
    context: &Context,
    source: &dyn SourceClient,
    repository: &RepositoryId,
    component: &Component,
    releases: &[ReleaseInfo],
    candidate: &Candidate,
    now: Timestamp,
) -> miette::Result<Readiness> {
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
            let asset = render(
                asset,
                &candidate.version.to_string(),
                &candidate.version.to_string(),
            );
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
        let tag = render(
            tag,
            &candidate.version.to_string(),
            &candidate.version.to_string(),
        );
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
