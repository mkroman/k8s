//! Pure path-to-app selection logic.
//!
//! These functions map repository paths, manifest inputs and previous run
//! statuses to the apps that must be selected. They perform no Git operations
//! and can be tested without repository access.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use astrarium_suite::AppName;
use astrarium_suite::manifest as suite_manifest;
use astrarium_suite::manifest::{AppSpec, Manifest};
use astrarium_suite::plan::{PreviousResults, SelectionReason};

/// Returns the shared input paths touched by `changed`, keeping only the
/// top-most changed shared path.
#[must_use]
pub(super) fn shared_changes(
    manifest: &Manifest,
    work_dir: &Path,
    changed: &BTreeSet<PathBuf>,
) -> BTreeSet<PathBuf> {
    let shared = shared_paths(manifest, work_dir);

    // Record the shared input that changed, not every file below it. This
    // keeps the reason readable when a whole source tree changed.
    let mut shared_changed: BTreeSet<PathBuf> = shared
        .iter()
        .filter(|candidate| changed.iter().any(|path| path_matches(path, candidate)))
        .cloned()
        .collect();
    let all_shared: Vec<PathBuf> = shared_changed.iter().cloned().collect();
    shared_changed.retain(|candidate| {
        !all_shared
            .iter()
            .any(|other| other != candidate && candidate.starts_with(other))
    });
    shared_changed
}

/// Selects apps from changed paths and previous-run statuses.
#[must_use]
pub(super) fn select_from_changes(
    manifest: &Manifest,
    work_dir: &Path,
    changed: &BTreeSet<PathBuf>,
    previous: &PreviousResults,
) -> Vec<(AppName, SelectionReason)> {
    let app_paths: Vec<Vec<PathBuf>> = manifest
        .apps
        .iter()
        .map(|app| app_selection_paths(manifest, work_dir, app))
        .collect();

    // A changed path belongs to the most specific app path that contains it.
    // This keeps a nested app such as `monitoring/cluster-exporters` from also
    // selecting its parent `monitoring` app, while still selecting two apps
    // that declare the same path.
    let mut matched: BTreeMap<usize, BTreeSet<PathBuf>> = BTreeMap::new();
    for path in changed {
        let mut candidates: Vec<(usize, usize)> = Vec::new();
        for (index, paths) in app_paths.iter().enumerate() {
            if let Some(depth) = paths
                .iter()
                .filter(|candidate| path_matches(path, candidate))
                .map(|candidate| candidate.components().count())
                .max()
            {
                candidates.push((index, depth));
            }
        }
        if let Some(max_depth) = candidates.iter().map(|(_, depth)| *depth).max() {
            for (index, depth) in candidates {
                if depth == max_depth {
                    matched.entry(index).or_default().insert(path.clone());
                }
            }
        }
    }

    let mut selected = Vec::new();
    for (index, app) in manifest.apps.iter().enumerate() {
        let reason = matched.get(&index).map_or_else(
            || {
                previous
                    .apps
                    .get(app.name.as_str())
                    .copied()
                    .filter(|status| status.needs_rerun())
                    .map(SelectionReason::PreviousRun)
            },
            |paths| Some(SelectionReason::Changed(paths.iter().cloned().collect())),
        );
        if let Some(reason) = reason {
            selected.push((app.name.clone(), reason));
        }
    }
    selected
}

fn app_selection_paths(manifest: &Manifest, work_dir: &Path, app: &AppSpec) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    paths.push(repo_path(manifest, work_dir, &app.source));
    paths.extend(
        app.watch
            .iter()
            .map(|path| repo_path(manifest, work_dir, path)),
    );
    paths.extend(
        app.values
            .iter()
            .map(|path| repo_path(manifest, work_dir, &app.source.join(path))),
    );
    if manifest.catalog.is_none()
        && let Some(common) = &app.common_values
    {
        paths.push(repo_path(manifest, work_dir, common));
    }
    if let Some(upgrade) = &app.upgrade {
        paths.extend(
            upgrade
                .from_values
                .iter()
                .map(|path| repo_path(manifest, work_dir, &app.source.join(path))),
        );
    }
    paths.retain(|path| !path.as_os_str().is_empty());
    paths.sort();
    paths.dedup();
    paths
}

fn shared_paths(manifest: &Manifest, work_dir: &Path) -> Vec<PathBuf> {
    let mut paths = BTreeSet::new();

    // The manifest is always shared: a change to the suite definition can
    // affect any app. This also covers manifests with a non-standard name.
    paths.insert(PathBuf::from("astrarium.toml"));

    if let Some(path) = &manifest.path
        && let Some(relative) = manifest_repo_path(path, work_dir)
    {
        paths.insert(relative);
    }
    if let Some(kind_config) = &manifest.cluster.kind_config {
        paths.insert(repo_path(manifest, work_dir, kind_config));
    }
    paths.insert(repo_path(manifest, work_dir, &manifest.argocd.install));
    for shared in &manifest.project.shared_paths {
        paths.insert(normalize_shared_path(repo_path(manifest, work_dir, shared)));
    }
    // A common values file is shared by every app that lists it, but the RFD
    // treats it as a suite-wide input: a change can alter any app's render.
    // Catalog mode selects common values users semantically instead.
    for app in &manifest.apps {
        if manifest.catalog.is_none()
            && let Some(common) = &app.common_values
        {
            paths.insert(repo_path(manifest, work_dir, common));
        }
    }

    paths.retain(|path| !path.as_os_str().is_empty());
    paths.into_iter().collect()
}

fn normalize_shared_path(path: PathBuf) -> PathBuf {
    // Accept the `dir/**` notation used in documentation as a directory
    // prefix; shared entries themselves are plain repository paths.
    let Some(directory) = path.to_str().and_then(|text| text.strip_suffix("/**")) else {
        return path;
    };
    PathBuf::from(directory)
}

fn manifest_repo_path(path: &Path, work_dir: &Path) -> Option<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::absolute(path).ok()?
    };
    absolute
        .strip_prefix(work_dir)
        .ok()
        .map(suite_manifest::normalize_lexically)
}

pub(super) fn repo_path(manifest: &Manifest, work_dir: &Path, path: &Path) -> PathBuf {
    let root = manifest
        .project
        .root
        .strip_prefix(work_dir)
        .unwrap_or_else(|_| Path::new(""));
    suite_manifest::normalize_lexically(&root.join(path))
}

fn path_matches(path: &Path, candidate: &Path) -> bool {
    path == candidate || path.starts_with(candidate)
}
