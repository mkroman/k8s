//! Repository-wide catalog defaults.

use serde::Deserialize;

/// Catalog defaults.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Minimum age before an update is proposed. `0s` disables the cooldown.
    #[serde(default = "default_min_age")]
    pub min_age: String,
    /// Minimum age of a release asset before it is considered complete.
    #[serde(default = "default_ready_after")]
    pub ready_after: String,
    /// Branch the updater branches from.
    #[serde(default = "default_branch")]
    pub default_branch: String,
    /// Directory holding one lock file per component, relative to the repo root.
    #[serde(default = "default_lock_dir")]
    pub lock_dir: String,
    /// Maximum number of release pages to read when looking for the latest tag.
    #[serde(default = "default_release_pages")]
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
