//! Helm release names derived from repository chart paths.

use std::path::{Component, Path, PathBuf};

use thiserror::Error;

/// A chart path that cannot be converted into a valid Helm release name.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ReleaseNameError {
    /// The path cannot be represented as a relative chart path.
    #[error("chart path {path} does not map to a valid Helm release name")]
    InvalidPath {
        /// The rejected chart path.
        path: PathBuf,
    },
    /// The derived name does not match the Helm release name regex.
    #[error("chart path {path} maps to invalid Helm release name {name:?}")]
    InvalidName {
        /// The chart path.
        path: PathBuf,
        /// The derived name.
        name: String,
    },
}

/// Returns whether `name` matches `[a-z0-9]([-a-z0-9]*[a-z0-9])?`.
#[must_use]
pub fn is_valid_release_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let valid_characters = bytes
        .iter()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-');
    valid_characters
        && bytes
            .first()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && bytes
            .last()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

/// Converts a repository-relative chart path into a Helm release name.
///
/// Path components are joined with `-`, so `monitoring/cluster-exporters`
/// becomes `monitoring-cluster-exporters`.
///
/// # Errors
///
/// Returns [`ReleaseNameError::InvalidPath`] when the path is absolute, escapes
/// the repository or is not UTF-8, and [`ReleaseNameError::InvalidName`] when
/// the derived name does not match the Helm release name regex.
pub fn release_name_for_chart(chart: &Path) -> Result<String, ReleaseNameError> {
    let mut name = String::new();
    for component in chart.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                let Some(part) = part.to_str() else {
                    return Err(ReleaseNameError::InvalidPath {
                        path: chart.to_path_buf(),
                    });
                };
                if !name.is_empty() {
                    name.push('-');
                }
                name.push_str(part);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ReleaseNameError::InvalidPath {
                    path: chart.to_path_buf(),
                });
            }
        }
    }
    if !is_valid_release_name(&name) {
        return Err(ReleaseNameError::InvalidName {
            path: chart.to_path_buf(),
            name,
        });
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{is_valid_release_name, release_name_for_chart};

    #[test]
    fn joins_chart_path_components_with_hyphens() {
        assert_eq!(
            release_name_for_chart(Path::new("monitoring/cluster-exporters")).expect("name"),
            "monitoring-cluster-exporters"
        );
        assert_eq!(
            release_name_for_chart(Path::new("apps")).expect("name"),
            "apps"
        );
        assert_eq!(
            release_name_for_chart(Path::new("./a/b")).expect("name"),
            "a-b"
        );
    }

    #[test]
    fn rejects_invalid_release_names() {
        for path in [
            Path::new(""),
            Path::new("Upper"),
            Path::new("foo/Bar"),
            Path::new("foo_bar"),
            Path::new("-leading"),
            Path::new("trailing-"),
            Path::new("../escape"),
            Path::new("/absolute"),
        ] {
            assert!(
                release_name_for_chart(path).is_err(),
                "{path:?} must be rejected"
            );
        }
        assert!(is_valid_release_name("a"));
        assert!(is_valid_release_name("a-b--c"));
        assert!(!is_valid_release_name("-a"));
        assert!(!is_valid_release_name("a-"));
        assert!(!is_valid_release_name("A"));
        assert!(!is_valid_release_name(""));
    }
}
