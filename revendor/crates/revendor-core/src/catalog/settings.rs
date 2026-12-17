//! Repository-wide catalog defaults.

use serde::Deserialize;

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
    /// Maximum number of release pages to read when looking for the latest tag.
    pub release_pages: usize,
    /// Repository that receives update branches and pull requests.
    pub publish_repository: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            min_age: default_min_age(),
            ready_after: default_ready_after(),
            default_branch: default_branch(),
            lock_dir: default_lock_dir(),
            release_pages: default_release_pages(),
            publish_repository: None,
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

const fn default_release_pages() -> usize {
    10
}

#[cfg(test)]
mod tests {
    use super::Settings;
    use toml::de::Error;

    #[test]
    fn fills_missing_settings_from_defaults() -> Result<(), Error> {
        let settings: Settings = toml::from_str("default_branch = \"trunk\"\n")?;
        assert_eq!(settings.default_branch, "trunk");
        assert_eq!(settings.min_age, "0s");
        assert_eq!(settings.ready_after, "10m");
        assert_eq!(settings.lock_dir, "revendor/locks");
        assert_eq!(settings.release_pages, 10);
        assert_eq!(settings.publish_repository, None);
        Ok(())
    }
}
