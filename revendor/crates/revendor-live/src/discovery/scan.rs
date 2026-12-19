//! Deterministic repository walking and file reads for discovery.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use revendor_core::Catalog;
use revendor_core::path;
use walkdir::WalkDir;

use super::collector::Collector;
use super::error::DiscoveryError;
use super::model::Discovery;
use super::{declarations, helm, workflow};

/// Scans `root` using the managers and declarations selected by `catalog`.
///
/// Files are visited in sorted repository-relative path order. `.git`, the
/// top-level `revendor` directory, configured lock directories, symlinks, and
/// non-UTF-8 paths are skipped. Manager and declaration paths are gated by
/// [`revendor_core::Managers`] enable patterns and `exclude_paths`.
///
/// # Errors
///
/// Returns [`DiscoveryError`] for directory walk failures, unreadable or
/// malformed candidate files, declaration path/shape diagnostics, dependency
/// ID collisions, and conflicting duplicate semantic occurrence locators.
pub fn discover(root: &Path, catalog: &Catalog) -> Result<Discovery, DiscoveryError> {
    let files = walk_repository(root, catalog)?;
    let mut collector = Collector::default();
    if catalog.managers.is_enabled("helm") {
        helm::discover(root, catalog, &files, &mut collector)?;
    }
    if catalog.managers.is_enabled("github-actions") {
        workflow::discover(root, catalog, &files, &mut collector)?;
    }
    declarations::discover(root, catalog, &files, &mut collector)?;
    Ok(collector.finish())
}

pub(crate) fn skipped_directories(catalog: &Catalog) -> BTreeSet<String> {
    let mut skipped = BTreeSet::new();
    skipped.insert("revendor".to_owned());
    for directory in [
        catalog.settings.lock_dir.as_str(),
        catalog.settings.dependency_lock_dir.as_str(),
    ] {
        let trimmed = directory.trim_end_matches('/');
        if !trimmed.is_empty() && trimmed != "." {
            skipped.insert(trimmed.to_owned());
        }
    }
    skipped
}

fn walk_repository(root: &Path, catalog: &Catalog) -> Result<Vec<String>, DiscoveryError> {
    let skipped = skipped_directories(catalog);
    let mut files = Vec::new();
    walk_directory(root, &skipped, &mut files)?;
    files.sort();
    Ok(files)
}

fn walk_directory(
    root: &Path,
    skipped: &BTreeSet<String>,
    files: &mut Vec<String>,
) -> Result<(), DiscoveryError> {
    let walker = WalkDir::new(root)
        .min_depth(1)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 || !entry.file_type().is_dir() {
                return true;
            }
            let Ok(relative) = entry.path().strip_prefix(root) else {
                return true;
            };
            let Some(relative) = relative.to_str() else {
                return false;
            };
            let relative = relative.replace('\\', "/");
            entry.file_name() != ".git" && !skipped.contains(&relative)
        });

    for entry in walker {
        let entry = entry.map_err(|error| {
            let path = error.path().map_or_else(
                || ".".to_owned(),
                |path| {
                    path.strip_prefix(root)
                        .ok()
                        .and_then(Path::to_str)
                        .map_or_else(|| path.display().to_string(), str::to_owned)
                },
            );
            DiscoveryError::File {
                path,
                message: format!("cannot walk directory: {error}"),
            }
        })?;
        let file_type = entry.file_type();
        if file_type.is_symlink() || !file_type.is_file() {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        let Some(relative) = relative.to_str() else {
            continue;
        };
        if !valid_repository_file_path(relative) {
            continue;
        }
        files.push(relative.to_owned());
    }
    Ok(())
}

fn valid_repository_file_path(relative: &str) -> bool {
    !relative.is_empty()
        && !relative.starts_with('/')
        && !relative.ends_with('/')
        && !relative.contains('\\')
        && !relative
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        && !relative
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
}

pub(crate) fn read_repository_text(
    root: &Path,
    relative: &str,
    locator: &str,
) -> Result<String, DiscoveryError> {
    let joined = path::safe_join(root, relative).map_err(|error| {
        DiscoveryError::diagnostic(
            relative,
            locator,
            format!("invalid repository-relative path: {error}"),
        )
    })?;
    fs::read_to_string(joined).map_err(|error| {
        DiscoveryError::diagnostic(relative, locator, format!("cannot read file: {error}"))
    })
}
