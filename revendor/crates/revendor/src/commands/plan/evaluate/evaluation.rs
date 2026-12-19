//! Upstream position model and evaluation for one component.

use jiff::Timestamp;
use miette::Result;
use revendor_core::catalog::Component;
use revendor_core::version::{self, Candidate};
use semver::Version;

use super::readiness::{self, Readiness};
use crate::context::Context;

/// One component's upstream position, as reported by `outdated`.
pub(in crate::commands) struct Evaluation {
    /// Component name.
    pub(in crate::commands) component: String,
    /// Currently locked version.
    pub(in crate::commands) current: Option<Version>,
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
    #[must_use]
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

/// Evaluates a component's upstream position against its lock and policy.
///
/// # Errors
///
/// Returns an error when loading the lock or upstream releases, parsing the
/// locked version, or checking candidate readiness fails.
pub(in crate::commands) async fn evaluate(
    context: &Context,
    component: &Component,
    allow_major: bool,
    now: Timestamp,
) -> Result<Evaluation> {
    use miette::IntoDiagnostic as _;

    let lock = context.lock(&component.name)?;
    let current: Option<Version> = lock
        .as_ref()
        .map(|lock| {
            lock.version
                .parse()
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
    let status = match readiness::readiness(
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

#[must_use]
fn evaluation(
    component: &Component,
    current: Option<Version>,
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
