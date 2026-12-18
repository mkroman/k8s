//! High-level change selection orchestration.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use astrarium_suite::Revision;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan;
use astrarium_suite::plan::{Plan, PlanError, PreviousResults, SelectionReason, SelectionRequest};
use serde_json::Error as JsonError;
use thiserror::Error;

use super::catalog;
use super::git::Repository;
use super::paths;

/// An error while selecting apps from the repository change set.
#[derive(Debug, Error)]
#[must_use]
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
    PreviousResultsJson(#[from] JsonError),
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
        return Ok(plan::select_all(manifest, request.head_or_default())?);
    }
    if !request.apps.is_empty() {
        return Ok(plan::select_explicit(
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

pub(super) fn select_changes(
    manifest: &Manifest,
    request: &SelectionRequest,
) -> Result<Plan, SelectionError> {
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
    let shared_changed = paths::shared_changes(manifest, work_dir, &changed);

    let selected = if shared_changed.is_empty() {
        let mut reasons: BTreeMap<_, _> =
            paths::select_from_changes(manifest, work_dir, &changed, &previous)
                .into_iter()
                .collect();
        if let Some(selection) =
            catalog::select_catalog_changes(manifest, &repository, base, head, &changed, work_dir)
        {
            let reason = SelectionReason::Changed(selection.changed_paths);
            if selection.fail_open {
                for app in &manifest.apps {
                    reasons.insert(app.name.clone(), reason.clone());
                }
            } else {
                for name in selection.apps {
                    if manifest.app(name.as_str()).is_none() {
                        continue;
                    }
                    reasons
                        .entry(name)
                        .and_modify(|existing| {
                            if matches!(existing, SelectionReason::PreviousRun(_)) {
                                *existing = reason.clone();
                            }
                        })
                        .or_insert_with(|| reason.clone());
                }
            }
        }
        reasons.into_iter().collect()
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
    Ok(plan::build_plan(manifest, selected, base, head)?)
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
