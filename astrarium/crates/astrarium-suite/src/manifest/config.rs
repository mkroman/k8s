//! Suite-wide, cluster, Argo CD, render, telemetry and registry settings.
//!
//! Each configuration section lives in its own child module and is re-exported
//! here so existing paths stay stable.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod argocd;
mod cluster;
mod registry;
mod render;
mod telemetry;

#[cfg(test)]
mod tests;

pub use argocd::ArgoCdConfig;
pub use cluster::{ClusterConfig, ClusterProvider};
pub use registry::{HOST_PLACEHOLDER, RegistryConfig, RegistryMirror};
pub use render::RenderConfig;
pub use telemetry::TelemetryConfig;

/// The serde default for boolean fields that opt in by default.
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
    /// The repository URL.
    pub url: String,
}

fn default_root() -> PathBuf {
    PathBuf::from(".")
}

fn default_main() -> String {
    "main".to_owned()
}
