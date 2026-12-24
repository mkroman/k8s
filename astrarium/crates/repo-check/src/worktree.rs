//! Gitignore-aware repository file discovery and path filters.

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

/// Returns whether `candidate` is selected by the optional path filters.
///
/// An empty filter list selects every candidate. Paths are compared relative
/// to `root`; a candidate matches a filter when it is the filter path itself
/// or below it.
#[must_use]
pub fn matches_path_filters(root: &Path, candidate: &Path, filters: &[PathBuf]) -> bool {
    if filters.is_empty() {
        return true;
    }
    let Some(candidate) = normalize_relative(root, candidate) else {
        return false;
    };
    filters.iter().any(|filter| {
        normalize_relative(root, filter).is_some_and(|filter| {
            filter.as_os_str().is_empty() || candidate == filter || candidate.starts_with(&filter)
        })
    })
}

fn normalize_relative(root: &Path, path: &Path) -> Option<PathBuf> {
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

    use super::{discover_files, matches_path_filters};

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
        assert!(matches_path_filters(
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
}
