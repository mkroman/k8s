//! Path resolution for repository-relative and output manifest paths.

use std::path::{Path, PathBuf};

use super::super::error::ManifestError;
use super::super::paths;
use super::Manifest;

impl Manifest {
    /// Resolves a repository-relative path and rejects escapes.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError::PathEscape`] when the path is absolute or
    /// contains too many parent components.
    pub fn resolve_path(&self, path: &Path) -> Result<PathBuf, ManifestError> {
        if path.is_absolute() {
            return Err(ManifestError::PathEscape {
                path: path.to_path_buf(),
            });
        }
        let joined = paths::normalize_lexically(&self.project.root.join(path));
        if !joined.starts_with(&self.project.root) {
            return Err(ManifestError::PathEscape {
                path: path.to_path_buf(),
            });
        }
        Ok(joined)
    }

    /// Resolves a path that may be absolute, such as a generated kubeconfig.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError::PathEscape`] when a relative path escapes the
    /// project root.
    pub fn resolve_output_path(&self, path: &Path) -> Result<PathBuf, ManifestError> {
        if path.is_absolute() {
            Ok(path.to_path_buf())
        } else {
            self.resolve_path(path)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use crate::manifest::{ManifestError, test_support};

    use super::*;

    #[test]
    fn rejects_path_escape() {
        let dir = tempfile::tempdir().expect("create temporary directory");
        let manifest = Manifest::from_toml_str(&test_support::base_manifest(""), dir.path())
            .expect("create temporary directory");
        let error = manifest
            .resolve_path(Path::new("../outside"))
            .expect_err("path escape rejected");
        assert!(matches!(error, ManifestError::PathEscape { .. }));
    }

    #[test]
    fn resolves_output_paths_with_and_without_a_root() {
        let dir = tempfile::tempdir().expect("create temporary directory");
        let manifest = Manifest::from_toml_str(&test_support::base_manifest(""), dir.path())
            .expect("create temporary directory");
        assert_eq!(
            manifest
                .resolve_output_path(Path::new(".astrarium/kubeconfig"))
                .expect("resolve output path"),
            manifest.project.root.join(".astrarium/kubeconfig")
        );
        assert_eq!(
            manifest
                .resolve_output_path(Path::new("/tmp/kubeconfig"))
                .expect("resolve output path"),
            PathBuf::from("/tmp/kubeconfig")
        );
    }
}
