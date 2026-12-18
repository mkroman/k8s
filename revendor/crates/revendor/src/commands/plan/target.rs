//! Target version and tag selection for planning one update.

use jiff::Timestamp;
use miette::Result;
use revendor_core::catalog::Component;
use semver::Version;

use super::evaluate::{self, EvaluationStatus};
use super::request::PlanRequest;
use crate::context::Context;

/// Target version and upstream tag selected for one component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::commands) struct Target {
    /// Target semantic version.
    pub(in crate::commands) version: Version,
    /// Upstream tag for the target version.
    pub(in crate::commands) tag: String,
}

/// Parses an explicit target version and returns it with its upstream tag.
///
/// # Errors
///
/// Returns an error when `text` is not a semantic version.
pub(in crate::commands) fn explicit_target(component: &Component, text: &str) -> Result<Target> {
    let version: Version = text
        .parse()
        .map_err(|error| miette::miette!("{text:?} is not a version: {error}"))?;
    Ok(Target {
        version,
        tag: format!("{}{text}", component.tag_prefix),
    })
}

/// Selects the version and tag to plan, or prints why there is nothing to do.
///
/// # Errors
///
/// Returns an error when target resolution fails.
pub(super) async fn resolve_target(
    context: &Context,
    component: &Component,
    request: &PlanRequest<'_>,
    now: Timestamp,
) -> Result<Option<Target>> {
    let name = component.name.as_str();
    if let Some(text) = request.to {
        return Ok(Some(explicit_target(component, text)?));
    }
    let evaluation =
        evaluate::evaluate(context, component, request.policy.allow_major, now).await?;
    match evaluation.status {
        EvaluationStatus::Update | EvaluationStatus::Unlocked => {
            let Some(candidate) = evaluation.allowed.or(evaluation.latest) else {
                println!("skip: {name} has no releases");
                return Ok(None);
            };
            Ok(Some(Target {
                version: candidate.version,
                tag: candidate.tag,
            }))
        }
        EvaluationStatus::Current => {
            println!("skip: {name} is up to date");
            Ok(None)
        }
        EvaluationStatus::NotReady(reason) => {
            println!("skip: {name} is not ready ({reason})");
            Ok(None)
        }
        EvaluationStatus::Refused => {
            println!("skip: {name} has no non-breaking update");
            Ok(None)
        }
        EvaluationStatus::Held => {
            println!("skip: {name} is held in its lock");
            Ok(None)
        }
    }
}
