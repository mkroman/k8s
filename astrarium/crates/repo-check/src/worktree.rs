//! Gitignore-aware repository file discovery and path filters.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use ignore::WalkBuilder;
use thiserror::Error;

/// An error while discovering repository files.
#[derive(Debug, Error)]
pub enum WorktreeError {
    /// The file walk failed.
    #[error("failed to walk {root}: {source}")]
    Walk {
        /// The walk root.
        root: PathBuf,
        /// The underlying `ignore` error.
        #[source]
        source: ignore::Error,
    },
}

/// Returns every non-ignored file below `root` as a sorted relative path.
///
/// The walk includes hidden directories such as `.github`, respects
/// `.gitignore` files (including in trees without a `.git` directory), and
/// never descends into `.git`, `target` or `.astrarium`.
///
/// # Errors
///
/// Returns [`WorktreeError::Walk`] when the directory walk encounters an
/// error.
pub fn discover_files(root: &Path) -> Result<Vec<PathBuf>, WorktreeError> {
    let mut files = Vec::new();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let skipped_name = matches!(
                entry.file_name().to_str(),
                Some(".git" | "target" | ".astrarium")
            );
            !(skipped_name && entry.file_type().is_some_and(|kind| kind.is_dir()))
        })
        .build();
    for entry in walker {
        let entry = entry.map_err(|source| WorktreeError::Walk {
            root: root.to_path_buf(),
            source,
        })?;
        if entry.file_type().is_some_and(|kind| kind.is_file()) {
            let relative = entry
                .path()
                .strip_prefix(root)
                .unwrap_or_else(|_| entry.path());
            files.push(relative.to_path_buf());
        }
    }
    files.sort();
    Ok(files)
}

/// Errors while normalizing a `--path` filter.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PathFilterError {
    /// The filter is empty.
    #[error("path filter must not be empty")]
    Empty,
    /// The filter is an absolute path.
    #[error("path filter must be relative to the repository root")]
    Absolute,
    /// The filter escapes the repository root through `..`.
    #[error("path filter escapes the repository root")]
    Escape,
}

/// Lexically normalizes a repository-relative `--path` filter.
///
/// `./`, duplicate and trailing separators are removed and in-root `..`
/// components are resolved (for example `monitoring/../grafana` becomes
/// `grafana`). `.` normalizes to the empty path, which selects the whole
/// repository. Empty, absolute and escaping filters are rejected.
///
/// # Errors
///
/// Returns [`PathFilterError`] when the filter is empty, absolute or escapes
/// the repository root.
pub fn normalize_path_filter(path: &Path) -> Result<PathBuf, PathFilterError> {
    if path.as_os_str().is_empty() {
        return Err(PathFilterError::Empty);
    }
    if path.is_absolute() {
        return Err(PathFilterError::Absolute);
    }
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_os_string()),
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err(PathFilterError::Escape);
                }
            }
            Component::RootDir | Component::Prefix(_) => return Err(PathFilterError::Absolute),
        }
    }
    let mut normalized = PathBuf::new();
    for part in parts {
        normalized.push(part);
    }
    Ok(normalized)
}

/// Returns whether `candidate` is selected by the optional path filters.
///
/// An empty filter list selects every candidate. Paths are compared relative
/// to `root`; filters are normalized with [`normalize_path_filter`], and a
/// candidate matches a filter when it is the filter path itself or below it.
/// Invalid filters never match.
#[must_use]
pub fn matches_path_filters(root: &Path, candidate: &Path, filters: &[PathBuf]) -> bool {
    if filters.is_empty() {
        return true;
    }
    let Some(candidate) = normalize_candidate(root, candidate) else {
        return false;
    };
    filters.iter().any(|filter| {
        normalize_path_filter(filter).is_ok_and(|filter| filter_matches(&candidate, &filter))
    })
}

/// Returns the indexes of path filters that match at least one candidate.
#[must_use]
pub(crate) fn matching_filter_indexes(
    root: &Path,
    candidates: &[PathBuf],
    filters: &[PathBuf],
) -> BTreeSet<usize> {
    filters
        .iter()
        .enumerate()
        .filter_map(|(index, filter)| {
            candidates
                .iter()
                .any(|candidate| {
                    matches_path_filters(root, candidate, std::slice::from_ref(filter))
                })
                .then_some(index)
        })
        .collect()
}

fn filter_matches(candidate: &Path, filter: &Path) -> bool {
    filter.as_os_str().is_empty() || candidate == filter || candidate.starts_with(filter)
}

fn normalize_candidate(root: &Path, path: &Path) -> Option<PathBuf> {
    let relative = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    let mut normalized = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => normalized.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(normalized)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        PathFilterError, discover_files, matches_path_filters, matching_filter_indexes,
        normalize_path_filter,
    };

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent directory");
        }
        std::fs::write(path, contents).expect("fixture file");
    }

    #[test]
    fn discovers_non_ignored_files_in_sorted_order() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write(root, ".gitignore", "ignored.yaml\nignored-dir/\n");
        write(root, "kept.yaml", "a: 1\n");
        write(root, "nested/untracked.yml", "b: 2\n");
        write(root, "ignored.yaml", "c: 3\n");
        write(root, "ignored-dir/drop.yaml", "d: 4\n");
        write(root, "target/out.yaml", "e: 5\n");
        write(root, ".astrarium/state.yaml", "f: 6\n");
        write(root, ".git/config", "g: 7\n");
        write(root, ".github/workflows/ci.yaml", "h: 8\n");

        let files = discover_files(root).expect("discovered files");
        assert_eq!(
            files,
            vec![
                PathBuf::from(".github/workflows/ci.yaml"),
                PathBuf::from(".gitignore"),
                PathBuf::from("kept.yaml"),
                PathBuf::from("nested/untracked.yml"),
            ]
        );
    }

    #[test]
    fn path_filters_match_exact_and_nested_paths() {
        let root = Path::new("/repo");
        let filters = vec![PathBuf::from("./monitoring/")];
        assert!(matches_path_filters(
            root,
            Path::new("monitoring/cluster-exporters"),
            &filters
        ));
        assert!(matches_path_filters(
            root,
            Path::new("monitoring"),
            &filters
        ));
        assert!(!matches_path_filters(
            root,
            Path::new("monitoring-extra"),
            &filters
        ));
        assert!(!matches_path_filters(root, Path::new("grafana"), &filters));
        assert!(matches_path_filters(root, Path::new("grafana"), &[]));
        assert!(matches_path_filters(
            root,
            Path::new("grafana"),
            &[PathBuf::from(".")]
        ));
        assert!(!matches_path_filters(
            root,
            Path::new("monitoring"),
            &[PathBuf::from("/repo/monitoring")]
        ));
        assert!(!matches_path_filters(
            root,
            Path::new("monitoring"),
            &[PathBuf::from("/other/monitoring")]
        ));
    }

    #[test]
    fn normalizes_in_root_parent_components_and_rejects_invalid_filters() {
        assert_eq!(
            normalize_path_filter(Path::new("monitoring/../grafana")).expect("normalized"),
            PathBuf::from("grafana")
        );
        assert_eq!(
            normalize_path_filter(Path::new("./monitoring//cluster-exporters/"))
                .expect("normalized"),
            PathBuf::from("monitoring/cluster-exporters")
        );
        assert_eq!(
            normalize_path_filter(Path::new(".")).expect("root"),
            PathBuf::new()
        );
        assert_eq!(
            normalize_path_filter(Path::new("foo/..")).expect("root"),
            PathBuf::new()
        );
        assert_eq!(
            normalize_path_filter(Path::new("")),
            Err(PathFilterError::Empty)
        );
        assert_eq!(
            normalize_path_filter(Path::new("/repo/monitoring")),
            Err(PathFilterError::Absolute)
        );
        assert_eq!(
            normalize_path_filter(Path::new("../outside")),
            Err(PathFilterError::Escape)
        );
        assert_eq!(
            normalize_path_filter(Path::new("monitoring/../../outside")),
            Err(PathFilterError::Escape)
        );

        let root = Path::new("/repo");
        assert!(matches_path_filters(
            root,
            Path::new("grafana"),
            &[PathBuf::from("monitoring/../grafana")]
        ));
        assert!(matches_path_filters(
            root,
            Path::new("grafana"),
            &[PathBuf::from(".")]
        ));
        assert!(!matches_path_filters(
            root,
            Path::new("grafana"),
            &[PathBuf::from("../../etc")]
        ));
        let matched = matching_filter_indexes(
            root,
            &[PathBuf::from("grafana"), PathBuf::from("monitoring")],
            &[
                PathBuf::from("monitoring/../grafana"),
                PathBuf::from("missing"),
                PathBuf::from("monitoring"),
            ],
        );
        assert_eq!(matched, [0, 2].into_iter().collect());
    }
}
