//! Semantic change selection for catalog-mode suites.
//!
//! When a configured catalog file changes, the old and new contents are read
//! from the resolved Git commits and converted into canonical semantic
//! snapshots. Parse, conversion and missing-blob failures fail open so an
//! unexpected catalog shape selects every imported app.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use astrarium_suite::AppName;
use astrarium_suite::manifest::{CatalogConfig, CatalogSnapshot, Manifest, RendererKind};
use gix::ObjectId;

use super::git::Repository;
use super::paths;
use super::select::SelectionError;

/// The catalog-derived apps selected for a change set.
pub(super) struct CatalogSelection {
    /// Head-imported apps selected by the semantic diff, or empty on fail-open.
    pub(super) apps: BTreeSet<AppName>,
    /// The configured catalog paths that changed.
    pub(super) changed_paths: Vec<PathBuf>,
    /// True when the snapshots could not be read, parsed or converted.
    pub(super) fail_open: bool,
}

/// Selects apps affected by changed catalog files.
///
/// Returns `None` when no configured catalog path changed, avoiding YAML
/// parsing for ordinary app-only changes.
pub(super) fn select_catalog_changes(
    manifest: &Manifest,
    repository: &Repository,
    base: Option<ObjectId>,
    head: ObjectId,
    changed: &BTreeSet<PathBuf>,
    work_dir: &Path,
) -> Option<CatalogSelection> {
    let config = manifest.catalog.as_ref()?;
    let apps_path = paths::repo_path(manifest, work_dir, &config.apps);
    let e2e_path = paths::repo_path(manifest, work_dir, &config.e2e);
    let common_path = config
        .common_values
        .as_deref()
        .map(|path| paths::repo_path(manifest, work_dir, path));

    let mut changed_paths = BTreeSet::new();
    if changed.contains(&apps_path) {
        changed_paths.insert(apps_path.clone());
    }
    if changed.contains(&e2e_path) {
        changed_paths.insert(e2e_path.clone());
    }
    if let Some(common) = &common_path
        && changed.contains(common)
    {
        changed_paths.insert(common.clone());
    }
    if changed_paths.is_empty() {
        return None;
    }
    let changed_paths: Vec<PathBuf> = changed_paths.into_iter().collect();

    match evaluate(
        manifest,
        config,
        repository,
        base,
        head,
        &apps_path,
        &e2e_path,
        common_path.as_deref(),
    ) {
        Ok(apps) => Some(CatalogSelection {
            apps,
            changed_paths,
            fail_open: false,
        }),
        Err(_) => Some(CatalogSelection {
            apps: BTreeSet::new(),
            changed_paths,
            fail_open: true,
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate(
    manifest: &Manifest,
    config: &CatalogConfig,
    repository: &Repository,
    base: Option<ObjectId>,
    head: ObjectId,
    apps_path: &Path,
    e2e_path: &Path,
    common_path: Option<&Path>,
) -> Result<BTreeSet<AppName>, SelectionError> {
    let apps_old = read_base_file(repository, base, apps_path)?;
    let e2e_old = read_base_file(repository, base, e2e_path)?;
    let common_old = match common_path {
        Some(path) => read_base_file(repository, base, path)?,
        None => None,
    };

    let apps_new = read_head_file(repository, head, apps_path)?;
    let e2e_new = read_head_file(repository, head, e2e_path)?;
    let common_new = match common_path {
        Some(path) => Some(read_head_file(repository, head, path)?),
        None => None,
    };

    let old_snapshot = CatalogSnapshot::from_yaml(
        apps_path,
        e2e_path,
        apps_old.as_deref(),
        e2e_old.as_deref(),
        common_path,
        common_old.as_deref(),
    )
    .map_err(catalog_error)?;
    let new_snapshot = CatalogSnapshot::from_yaml(
        apps_path,
        e2e_path,
        Some(&apps_new),
        Some(&e2e_new),
        common_path,
        common_new.as_deref(),
    )
    .map_err(catalog_error)?;

    let changes = new_snapshot.changed_apps(&old_snapshot);
    let mut apps: BTreeSet<AppName> = changes
        .apps()
        .iter()
        .filter(|name| manifest.app(name.as_str()).is_some())
        .cloned()
        .collect();

    if changes.common_values_changed()
        && let Some(common) = config.common_values.as_deref()
    {
        for app in &manifest.apps {
            if app.renderer == RendererKind::Helm && app.common_values.as_deref() == Some(common) {
                apps.insert(app.name.clone());
            }
        }
    }

    Ok(apps)
}

fn read_base_file(
    repository: &Repository,
    base: Option<ObjectId>,
    path: &Path,
) -> Result<Option<String>, SelectionError> {
    let Some(commit) = base else {
        return Ok(None);
    };
    let Some(bytes) = repository.file_at(commit, path)? else {
        return Ok(None);
    };
    decode_utf8(path, bytes).map(Some)
}

fn read_head_file(
    repository: &Repository,
    head: ObjectId,
    path: &Path,
) -> Result<String, SelectionError> {
    let bytes = repository.file_at(head, path)?.ok_or_else(|| {
        SelectionError::Git(format!(
            "configured catalog file {} is missing at head",
            path.display()
        ))
    })?;
    decode_utf8(path, bytes)
}

fn decode_utf8(path: &Path, bytes: Vec<u8>) -> Result<String, SelectionError> {
    String::from_utf8(bytes).map_err(|error| {
        SelectionError::Git(format!(
            "catalog file {} is not UTF-8: {error}",
            path.display()
        ))
    })
}

fn catalog_error(error: impl std::fmt::Display) -> SelectionError {
    SelectionError::Git(format!("catalog snapshot failed: {error}"))
}
