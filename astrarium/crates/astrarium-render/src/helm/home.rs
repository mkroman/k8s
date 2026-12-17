//! Isolated Helm repository configuration and cache directories.

use std::path::{Path, PathBuf};

use tempfile::{Builder, TempDir};

use crate::error::RenderError;

/// An isolated Helm repository configuration and cache.
///
/// Astrarium registers chart dependency repositories in this home instead of
/// the user's `~/.config/helm`, so a test run does not mutate the ambient Helm
/// configuration. Sharing one home across renders keeps dependency downloads
/// warm within a run.
#[derive(Debug)]
pub struct HelmHome {
    root: PathBuf,
    _temporary: Option<TempDir>,
}

impl HelmHome {
    /// Creates a temporary Helm home that is removed on drop.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::Io`] when the temporary directory cannot be
    /// created.
    pub fn temporary() -> Result<Self, RenderError> {
        let temporary = Builder::new()
            .prefix("astrarium-helm-")
            .tempdir()
            .map_err(|source| RenderError::io(std::env::temp_dir(), source))?;
        Ok(Self::from_temporary(temporary))
    }

    /// Creates a temporary Helm home inside `root` that is removed on drop.
    ///
    /// Use this when the caller already owns a temporary working directory, so
    /// the Helm home is cleaned up with that directory.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::Io`] when the temporary directory cannot be
    /// created.
    pub fn temporary_in(root: impl AsRef<Path>) -> Result<Self, RenderError> {
        let root = root.as_ref();
        let temporary =
            tempfile::tempdir_in(root).map_err(|source| RenderError::io(root, source))?;
        Ok(Self::from_temporary(temporary))
    }

    fn from_temporary(temporary: TempDir) -> Self {
        let root = temporary.path().to_path_buf();
        Self {
            root,
            _temporary: Some(temporary),
        }
    }

    /// Uses `root` as a persistent Helm home.
    #[must_use]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root: PathBuf = root.into();
        Self {
            root,
            _temporary: None,
        }
    }

    /// Returns the home's root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Creates the home directories and returns the Helm environment overrides
    /// that point Helm at them.
    pub(super) fn environment(&self) -> Result<Vec<(String, String)>, RenderError> {
        let repository = self.root.join("repository");
        let cache = self.root.join("cache");
        for path in [&self.root, &repository, &cache] {
            std::fs::create_dir_all(path)
                .map_err(|source| RenderError::io(path.clone(), source))?;
        }
        Ok(vec![
            (
                "HELM_REPOSITORY_CONFIG".to_owned(),
                self.root.join("repositories.yaml").display().to_string(),
            ),
            (
                "HELM_REPOSITORY_CACHE".to_owned(),
                repository.display().to_string(),
            ),
            ("HELM_CACHE_HOME".to_owned(), cache.display().to_string()),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::HelmHome;

    #[test]
    fn temporary_home_in_parent_is_cleaned_up_on_drop() {
        let parent = tempfile::tempdir().expect("parent tempdir");
        let home = HelmHome::temporary_in(parent.path()).expect("temporary Helm home");
        assert_eq!(home.root().parent(), Some(parent.path()));
        assert!(home.root().is_dir());
        let root = home.root().to_path_buf();
        drop(home);
        assert!(
            !root.exists(),
            "the temporary Helm home must be removed on drop"
        );
    }
}
