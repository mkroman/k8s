//! Repository change-scope evaluation.
//!
//! This module implements `astrarium changes`: a scope is loaded from a
//! repository-owned configuration file, the base/head range is resolved from
//! explicit revisions or the GitHub Actions context with `gix`, and changed
//! paths plus chart/Kustomization roots are mapped to a skip, target or full
//! run decision. Git, tree-discovery and event-resolution failures fail closed
//! as an uncertain full run instead of skipping work.

mod config;
mod event;
mod git;
mod glob;
mod model;
mod scope;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use astrarium_suite::{Revision, ValueError};
use thiserror::Error;

use self::event::GitHubContext;

pub use config::{
    CONFIG_SCHEMA_VERSION, ChangesConfig, ConfigError, Scope, Selector, SelectorKind,
    validate_config_path,
};
pub use glob::{PathPattern, PatternError};
pub use model::{
    ChangeReport, Decision, PathValueError, REPORT_SCHEMA_VERSION, Reason, RepoPath, ScopeName,
    ScopeNameError, Target,
};

/// A request to evaluate one repository change scope.
#[derive(Clone, Debug)]
pub struct ChangesRequest {
    /// The scope to evaluate.
    pub scope: ScopeName,
    /// The changes configuration path used to detect config-file changes.
    /// Relative paths are resolved against the repository work tree; the CLI
    /// resolves its `--config` argument against the current directory first.
    /// The path must be a clean relative or absolute path without `.` or `..`
    /// components; dot components fail closed as an uncertain full run.
    pub config_path: PathBuf,
    /// An explicit base revision. Supplying `base` or `head` disables GitHub
    /// event resolution and computes a merge base locally.
    pub base: Option<Revision>,
    /// An explicit head revision. Defaults to `HEAD`.
    pub head: Option<Revision>,
    /// Resolve the diff range from the GitHub Actions environment.
    pub github: bool,
    /// Force a full run with reason `all`.
    pub all: bool,
}

/// An error evaluating a change scope.
#[derive(Debug, Error)]
pub enum ChangesError {
    /// The requested scope is not configured.
    #[error("unknown change scope {scope}; available scopes: {available}")]
    UnknownScope {
        /// The requested scope.
        scope: ScopeName,
        /// The configured scope names in sorted order.
        available: String,
    },
    /// A resolved revision was not a valid semantic revision.
    #[error(transparent)]
    Value(#[from] ValueError),
    /// The blocking evaluation task panicked or was cancelled.
    #[error("changes task failed: {0}")]
    Join(String),
}

/// Evaluates a change scope without blocking the async runtime.
///
/// # Errors
///
/// Returns [`ChangesError`] when the scope is unknown or the blocking task
/// fails. Git and event-resolution uncertainty is returned in the report as a
/// `run_full` decision with `uncertain: true`.
pub async fn evaluate(
    config: &ChangesConfig,
    request: &ChangesRequest,
) -> Result<ChangeReport, ChangesError> {
    let config = config.clone();
    let request = request.clone();
    tokio::task::spawn_blocking(move || evaluate_blocking(&config, &request))
        .await
        .map_err(|error| ChangesError::Join(error.to_string()))?
}

/// Evaluates a change scope synchronously, using the process environment for
/// `--github` resolution.
///
/// # Errors
///
/// Returns [`ChangesError`] when the scope is unknown or a resolved revision
/// cannot be represented. Git and event-resolution uncertainty is returned in
/// the report as a `run_full` decision with `uncertain: true`.
pub fn evaluate_blocking(
    config: &ChangesConfig,
    request: &ChangesRequest,
) -> Result<ChangeReport, ChangesError> {
    let github = GitHubContext::from_env();
    evaluate_blocking_with_context(config, request, &github, None)
}

pub(crate) fn evaluate_blocking_with_context(
    config: &ChangesConfig,
    request: &ChangesRequest,
    github: &GitHubContext,
    root: Option<&Path>,
) -> Result<ChangeReport, ChangesError> {
    let scope = config.scope(&request.scope).ok_or_else(|| {
        let available = config.scope_names().join(", ");
        let available = if available.is_empty() {
            "none".to_owned()
        } else {
            available
        };
        ChangesError::UnknownScope {
            scope: request.scope.clone(),
            available,
        }
    })?;

    if request.all {
        let (base, head) = git::best_effort_range(request, root);
        return Ok(ChangeReport {
            schema_version: REPORT_SCHEMA_VERSION,
            scope: request.scope.clone(),
            base: revision_option(base)?,
            head: revision_option(head)?,
            decision: Decision::RunFull,
            targets: Vec::new(),
            uncertain: false,
            reasons: vec![Reason::All],
        });
    }

    match git::collect_blocking(request, github, root) {
        Ok(resolved) => {
            let selection = scope::evaluate(
                scope.selector(),
                scope.full_on(),
                &resolved.changed_paths,
                &resolved.base_units,
                &resolved.head_units,
                &resolved.config_paths,
            );
            Ok(ChangeReport {
                schema_version: REPORT_SCHEMA_VERSION,
                scope: request.scope.clone(),
                base: Some(revision(resolved.base)?),
                head: Some(revision(resolved.head)?),
                decision: selection.decision,
                targets: selection.targets,
                uncertain: false,
                reasons: selection.reasons,
            })
        }
        Err(uncertainty) => Ok(ChangeReport {
            schema_version: REPORT_SCHEMA_VERSION,
            scope: request.scope.clone(),
            base: revision_option(uncertainty.base)?,
            head: revision_option(uncertainty.head)?,
            decision: Decision::RunFull,
            targets: Vec::new(),
            uncertain: true,
            reasons: vec![Reason::Uncertain {
                message: uncertainty.message,
            }],
        }),
    }
}

fn revision_option(id: Option<gix::ObjectId>) -> Result<Option<Revision>, ChangesError> {
    id.map(revision).transpose()
}

fn revision(id: gix::ObjectId) -> Result<Revision, ChangesError> {
    Revision::new(id.to_string()).map_err(ChangesError::from)
}
