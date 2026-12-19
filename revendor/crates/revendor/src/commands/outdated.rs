//! The `outdated` command.

use jiff::Timestamp;
use miette::Result;
use serde_json::Value;

use super::plan::{self, EvaluationStatus};
use crate::context::Context;

/// Reports upstream versions and whether an update is available.
///
/// # Errors
///
/// Returns an error when evaluation or JSON serialization fails.
pub(super) async fn run(
    context: &Context,
    only: Option<&str>,
    allow_major: bool,
    json: bool,
) -> Result<i32> {
    use miette::IntoDiagnostic as _;

    let now = Timestamp::now();
    let mut rows = Vec::new();
    for component in &context.catalog.components {
        if only.is_some_and(|name| name != component.name) {
            continue;
        }
        let evaluation = plan::evaluate(context, component, allow_major, now).await?;
        rows.push(evaluation);
    }
    if json {
        let values: Vec<Value> = rows
            .iter()
            .map(|row| {
                let unit = context
                    .catalog
                    .group_for_component(&row.component)
                    .map_or(row.component.as_str(), |group| group.name.as_str());
                serde_json::json!({
                    "component": row.component,
                    "unit": unit,
                    "current": row.current.as_ref().map(ToString::to_string),
                    "latest": row.latest.as_ref().map(|candidate| candidate.version.to_string()),
                    "allowed": row.allowed.as_ref().map(|candidate| candidate.version.to_string()),
                    "status": row.status.label(),
                    "reason": match &row.status {
                        EvaluationStatus::NotReady(reason) => Some(reason),
                        _ => None,
                    },
                    "tag": row
                        .allowed
                        .as_ref()
                        .map(|candidate| candidate.tag.as_str()),
                    "release_url": row
                        .allowed
                        .as_ref()
                        .and_then(|candidate| candidate.release_url.as_deref()),
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&values).into_diagnostic()?
        );
        return Ok(0);
    }
    println!(
        "{:<24} {:<12} {:<12} {:<12} STATUS",
        "COMPONENT", "CURRENT", "LATEST", "ALLOWED"
    );
    for row in &rows {
        let current = row
            .current
            .as_ref()
            .map_or_else(|| "-".to_owned(), ToString::to_string);
        let latest = row
            .latest
            .as_ref()
            .map_or_else(|| "-".to_owned(), |candidate| candidate.version.to_string());
        let allowed = row
            .allowed
            .as_ref()
            .map_or_else(|| "-".to_owned(), |candidate| candidate.version.to_string());
        let status = match &row.status {
            EvaluationStatus::NotReady(reason) => format!("not-ready ({reason})"),
            other => other.label().to_owned(),
        };
        println!(
            "{:<24} {:<12} {:<12} {:<12} {}",
            row.component, current, latest, allowed, status
        );
    }
    Ok(0)
}
