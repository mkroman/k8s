//! Lexical path normalization for manifest paths.

use std::path::{Component, Path, PathBuf};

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
}
