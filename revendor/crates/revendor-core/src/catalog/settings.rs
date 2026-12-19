//! Repository-wide catalog defaults.

use serde::{Deserialize, Serialize};

/// The largest version bump a live dependency update may propose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DependencyBump {
    /// Allow only patch updates.
    Patch,
    /// Allow patch and minor updates.
    #[default]
    Minor,
    /// Allow patch, minor, and major updates.
    Major,
}

impl DependencyBump {
    /// Returns the stable lowercase name used in catalogues and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Patch => "patch",
            Self::Minor => "minor",
            Self::Major => "major",
        }
    }
}

/// Defaults for live dependency declarations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DependencySettings {
    /// Largest version bump proposed without an explicit override.
    pub max_bump: DependencyBump,
    /// Minimum age before an update is proposed. `0s` disables the cooldown.
    pub min_age: String,
    /// Minimum age of a release before it is considered ready.
    pub ready_after: String,
}

impl Default for DependencySettings {
    fn default() -> Self {
        Self {
            max_bump: DependencyBump::Minor,
            min_age: "0s".to_owned(),
            ready_after: "10m".to_owned(),
        }
    }
}

/// Catalog defaults.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Minimum age before an update is proposed. `0s` disables the cooldown.
    pub min_age: String,
    /// Minimum age of a release asset before it is considered complete.
    pub ready_after: String,
    /// Branch the updater branches from.
    pub default_branch: String,
    /// Directory holding one lock file per component, relative to the repo root.
    pub lock_dir: String,
    /// Normalized repository-relative directory holding one lock file per live
    /// dependency.
    pub dependency_lock_dir: String,
    /// Maximum number of release pages to read when looking for the latest tag.
    pub release_pages: usize,
    /// Repository that receives update branches and pull requests.
    pub publish_repository: Option<String>,
    /// Defaults for live dependency declarations.
    #[serde(default)]
    pub dependencies: DependencySettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            min_age: default_min_age(),
            ready_after: default_ready_after(),
            default_branch: default_branch(),
            lock_dir: default_lock_dir(),
            dependency_lock_dir: default_dependency_lock_dir(),
            release_pages: default_release_pages(),
            publish_repository: None,
            dependencies: DependencySettings::default(),
        }
    }
}

fn default_min_age() -> String {
    "0s".to_owned()
}

fn default_ready_after() -> String {
    "10m".to_owned()
}

fn default_branch() -> String {
    "main".to_owned()
}

fn default_lock_dir() -> String {
    "revendor/locks".to_owned()
}

fn default_dependency_lock_dir() -> String {
    "revendor/locks/dependencies".to_owned()
}

const fn default_release_pages() -> usize {
    10
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use toml::de::Error;

    use super::{DependencyBump, DependencySettings, Settings};

    #[test]
    fn fills_missing_settings_from_defaults() -> Result<(), Error> {
        let settings: Settings = toml::from_str("default_branch = \"trunk\"\n")?;
        assert_eq!(settings.default_branch, "trunk");
        assert_eq!(settings.min_age, "0s");
        assert_eq!(settings.ready_after, "10m");
        assert_eq!(settings.lock_dir, "revendor/locks");
        assert_eq!(settings.dependency_lock_dir, "revendor/locks/dependencies");
        assert_eq!(settings.release_pages, 10);
        assert_eq!(settings.publish_repository, None);
        assert_eq!(settings.dependencies, DependencySettings::default());
        assert_eq!(settings.dependencies.max_bump, DependencyBump::Minor);
        assert_eq!(settings.dependencies.min_age, "0s");
        assert_eq!(settings.dependencies.ready_after, "10m");
        Ok(())
    }

    #[test]
    fn reads_dependency_settings() -> Result<(), Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Root {
            #[serde(default)]
            settings: Settings,
        }

        let root: Root = toml::from_str(
            r#"
[settings.dependencies]
max_bump = "major"
min_age = "1h"
ready_after = "30m"
"#,
        )?;
        assert_eq!(root.settings.dependencies.max_bump, DependencyBump::Major);
        assert_eq!(root.settings.dependencies.min_age, "1h");
        assert_eq!(root.settings.dependencies.ready_after, "30m");
        Ok(())
    }

    #[test]
    fn rejects_unknown_dependency_settings() {
        let result: Result<DependencySettings, Error> =
            toml::from_str("max_bump = \"minor\"\nextra = true\n");
        assert!(
            result.is_err(),
            "unknown dependency setting fields must be rejected"
        );
    }
}
