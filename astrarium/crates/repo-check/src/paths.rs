//! Relative path validation and lexical normalization.
//!
//! Catalogue source paths and values files are repository-relative. The
//! lexical normalization itself is shared with Astrarium through
//! [`astrarium_suite::manifest::normalize_lexically`]; this module adds the
//! validation that rejects absolute paths, empty paths and escapes outside the
//! repository or chart directory.

use std::path::{Component, Path, PathBuf};

use thiserror::Error;

/// A path that is not a valid relative path below its root.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum RelativePathError {
    /// The path is absolute.
    #[error("path must be relative")]
    Absolute,
    /// The path is empty or normalizes to the current directory.
    #[error("path must not be empty or \".\"")]
    Empty,
    /// The path escapes its root through `..`.
    #[error("path escapes its root directory")]
    Escape,
}

/// Validates and lexically normalizes a relative path.
///
/// `./`, duplicate separators and trailing separators are removed, and
/// in-root `..` components are resolved. Absolute paths, empty paths and paths
/// that escape through `..` are rejected.
///
/// # Errors
///
/// Returns [`RelativePathError`] when `path` is absolute, empty or escapes its
/// root.
pub fn normalize_relative(path: &Path) -> Result<PathBuf, RelativePathError> {
    if path.is_absolute() {
        return Err(RelativePathError::Absolute);
    }
    let mut depth = 0_usize;
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                let Some(remaining) = depth.checked_sub(1) else {
                    return Err(RelativePathError::Escape);
                };
                depth = remaining;
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(RelativePathError::Absolute);
            }
        }
    }
    let normalized = astrarium_suite::manifest::normalize_lexically(path);
    if normalized.as_os_str().is_empty() {
        return Err(RelativePathError::Empty);
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{RelativePathError, normalize_relative};

    #[test]
    fn normalizes_dot_duplicate_and_trailing_separators() {
        assert_eq!(
            normalize_relative(Path::new("./demo")).expect("normalized"),
            PathBuf::from("demo")
        );
        assert_eq!(
            normalize_relative(Path::new("./monitoring//cluster-exporters/")).expect("normalized"),
            PathBuf::from("monitoring/cluster-exporters")
        );
        assert_eq!(
            normalize_relative(Path::new("demo/../other")).expect("normalized"),
            PathBuf::from("other")
        );
    }

    #[test]
    fn rejects_absolute_empty_and_escaping_paths() {
        for (path, expected) in [
            (Path::new("/abs/demo"), RelativePathError::Absolute),
            (Path::new(""), RelativePathError::Empty),
            (Path::new("."), RelativePathError::Empty),
            (Path::new("demo/.."), RelativePathError::Empty),
            (Path::new(".."), RelativePathError::Escape),
            (Path::new("../demo"), RelativePathError::Escape),
            (Path::new("demo/../../other"), RelativePathError::Escape),
        ] {
            assert_eq!(normalize_relative(path), Err(expected), "{path:?}");
        }
    }
}
