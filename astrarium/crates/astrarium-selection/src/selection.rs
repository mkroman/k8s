//! Git-backed change selection.
//!
//! This module owns the public entry points ([`select`] and
//! [`select_blocking`]), [`SelectionError`], and the high-level change
//! selection orchestration. Git history access lives in the private `git`
//! submodule: repository discovery, revision resolution, merge-base selection
//! and tree diffing, all computed with `gix` without invoking a `git`
//! executable. Pure path-to-app matching lives in the private `paths`
//! submodule.

mod git;
mod paths;
#[cfg(test)]
mod tests;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use astrarium_suite::Revision;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan::{
    Plan, PlanError, PreviousResults, SelectionReason, SelectionRequest, build_plan, select_all,
    select_explicit,
};
use thiserror::Error;

use self::git::Repository;
use self::paths::{select_from_changes, shared_changes};

/// An error while selecting apps from the repository change set.
#[derive(Debug, Error)]
pub enum SelectionError {
    /// Building the plan from the selected apps failed.
    #[error(transparent)]
    Plan(#[from] PlanError),
    /// The previous-run JSON could not be read.
    #[error("failed to read previous results {path}: {source}")]
    PreviousResults {
        /// The JSON path.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
    /// The previous-run JSON is invalid.
    #[error("invalid previous results: {0}")]
    PreviousResultsJson(#[from] serde_json::Error),
    /// A Git operation failed.
    #[error("git operation failed: {0}")]
    Git(String),
    /// The blocking selection task panicked or was cancelled.
    #[error("selection task failed: {0}")]
    Join(String),
}

/// Selects apps synchronously. This performs blocking Git I/O and must not be
/// called from an async task without [`tokio::task::spawn_blocking`].
///
/// # Errors
///
/// Returns [`SelectionError`] when the request is invalid, the repository
/// cannot be read, or the manifest dependency graph is invalid.
pub fn select_blocking(
    manifest: &Manifest,
    request: &SelectionRequest,
) -> Result<Plan, SelectionError> {
    if request.all && !request.apps.is_empty() {
        return Err(PlanError::ConflictingSelection.into());
    }
    if request.all {
        return Ok(select_all(manifest, request.head_or_default())?);
    }
    if !request.apps.is_empty() {
        return Ok(select_explicit(
            manifest,
            &request.apps,
            request.head_or_default(),
        )?);
    }
    select_changes(manifest, request)
}

/// Selects apps without blocking the async runtime.
///
/// Explicit and whole-suite selections are resolved immediately. Change
/// selection runs the `gix` work in [`tokio::task::spawn_blocking`].
///
/// # Errors
///
/// Returns [`SelectionError`] when the request is invalid, the repository
/// cannot be read, or the manifest dependency graph is invalid.
pub async fn select(
    manifest: &Manifest,
    request: &SelectionRequest,
) -> Result<Plan, SelectionError> {
    if request.all || !request.apps.is_empty() {
        return select_blocking(manifest, request);
    }
    let manifest = manifest.clone();
    let request = request.clone();
    tokio::task::spawn_blocking(move || select_blocking(&manifest, &request))
        .await
        .map_err(|error| SelectionError::Join(error.to_string()))?
}

fn select_changes(manifest: &Manifest, request: &SelectionRequest) -> Result<Plan, SelectionError> {
    let repository = Repository::discover(&manifest.project.root)?;
    let head = repository.resolve_head(request)?;
    let previous = read_previous_results(request.previous_results.as_deref())?;
    for name in previous.apps.keys() {
        if manifest.app(name).is_none() {
            return Err(PlanError::UnknownApp(name.clone()).into());
        }
    }
    let base = repository.resolve_base(manifest, request, &previous, head)?;
    let changed = repository.changed_paths(base, head)?;
    let work_dir = repository.work_dir();
    let shared_changed = shared_changes(manifest, work_dir, &changed);

    let selected = if shared_changed.is_empty() {
        select_from_changes(manifest, work_dir, &changed, &previous)
    } else {
        let paths: Vec<PathBuf> = shared_changed.into_iter().collect();
        manifest
            .apps
            .iter()
            .map(|app| {
                (
                    app.name.clone(),
                    SelectionReason::SharedChanged(paths.clone()),
                )
            })
            .collect()
    };

    let base = base
        .map(|id| Revision::new(id.to_string()))
        .transpose()
        .map_err(PlanError::from)?;
    let head = Revision::new(head.to_string()).map_err(PlanError::from)?;
    Ok(build_plan(manifest, selected, base, head)?)
}

fn read_previous_results(path: Option<&Path>) -> Result<PreviousResults, SelectionError> {
    let Some(path) = path else {
        return Ok(PreviousResults::default());
    };
    let source = fs::read_to_string(path).map_err(|source| SelectionError::PreviousResults {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_str(&source).map_err(SelectionError::PreviousResultsJson)
}
