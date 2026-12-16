//! Lexical path normalization and manifest source path conventions.

use std::path::{Component, Path, PathBuf};

/// Returns `true` when `path` contains a Kustomize configuration file.
#[must_use]
pub fn is_kustomization_dir(path: &Path) -> bool {
    ["kustomization.yaml", "kustomization.yml", "Kustomization"]
        .iter()
        .any(|name| path.join(name).is_file())
}

/// Returns the `overlays/kind` overlay when `source` has a kind Kustomization.
#[must_use]
pub fn kind_overlay(source: &Path) -> Option<PathBuf> {
    let overlay = source.join("overlays/kind");
    is_kustomization_dir(&overlay).then_some(overlay)
}

/// Normalizes a path without touching the filesystem.
///
/// `.` components are dropped, `..` components pop the preceding component and
/// a root or prefix is kept. Leading `..` components of a relative path are
/// dropped because they cannot be resolved lexically.
#[must_use]
pub fn normalize_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_cur_dir_components() {
        assert_eq!(
            normalize_lexically(Path::new("a/./b/./c")),
            PathBuf::from("a/b/c")
        );
    }

    #[test]
    fn resolves_parent_components() {
        assert_eq!(
            normalize_lexically(Path::new("a/b/../c")),
            PathBuf::from("a/c")
        );
        assert_eq!(normalize_lexically(Path::new("a/..")), PathBuf::new());
    }

    #[test]
    fn keeps_absolute_paths_and_ignores_parents_above_the_root() {
        assert_eq!(
            normalize_lexically(Path::new("/a/../b")),
            PathBuf::from("/b")
        );
        assert_eq!(normalize_lexically(Path::new("/../a")), PathBuf::from("/a"));
    }

    #[test]
    fn drops_leading_parents_of_relative_paths() {
        assert_eq!(normalize_lexically(Path::new("../a")), PathBuf::from("a"));
        assert_eq!(
            normalize_lexically(Path::new("../../a/b")),
            PathBuf::from("a/b")
        );
    }

    #[test]
    fn keeps_an_empty_path_empty() {
        assert_eq!(normalize_lexically(Path::new("")), PathBuf::new());
        assert_eq!(normalize_lexically(Path::new(".")), PathBuf::new());
    }

    #[test]
    fn drops_trailing_separators() {
        assert_eq!(normalize_lexically(Path::new("a/b/")), PathBuf::from("a/b"));
    }

    #[test]
    fn detects_kustomization_directories() {
        let directory = tempfile::tempdir().expect("tempdir");
        assert!(!is_kustomization_dir(directory.path()));
        for name in ["kustomization.yaml", "kustomization.yml", "Kustomization"] {
            let path = directory.path().join(name);
            std::fs::write(&path, "").expect("kustomization");
            assert!(is_kustomization_dir(directory.path()));
            std::fs::remove_file(&path).expect("remove");
        }
    }

    #[test]
    fn finds_kind_overlays() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("app");
        assert_eq!(kind_overlay(&source), None);

        let overlay = source.join("overlays/kind");
        std::fs::create_dir_all(&overlay).expect("overlay");
        assert_eq!(kind_overlay(&source), None);

        std::fs::write(overlay.join("kustomization.yaml"), "").expect("kustomization");
        assert_eq!(kind_overlay(&source), Some(overlay));
    }
}
