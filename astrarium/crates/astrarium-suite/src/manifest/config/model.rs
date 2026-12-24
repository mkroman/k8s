//! Suite-wide project settings and Helm repositories.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::HelmRepositoryUrl;

/// The serde default for boolean fields that opt in by default.
#[must_use]
pub(crate) const fn default_true() -> bool {
    true
}

/// Suite-wide configuration.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    /// A human-readable suite name.
    pub name: String,
    /// The repository root, relative to the manifest file.
    #[serde(default = "default_root")]
    pub root: PathBuf,
    /// The branch that change selection compares against.
    #[serde(default = "default_main")]
    pub base_branch: String,
    /// Repository-relative paths that select every app when they change.
    ///
    /// The manifest itself, the kind configuration and the Argo CD install
    /// directory are always treated as shared. Use this list for anything else,
    /// such as a shared values file or the orchestrator's own source tree.
    #[serde(default)]
    pub shared_paths: Vec<PathBuf>,
}

/// A Helm chart repository that must be registered for dependency builds.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HelmRepository {
    /// The local Helm repository name.
    pub name: String,
    /// The validated repository URL.
    pub url: HelmRepositoryUrl,
}

fn default_root() -> PathBuf {
    PathBuf::from(".")
}

fn default_main() -> String {
    "main".to_owned()
}
