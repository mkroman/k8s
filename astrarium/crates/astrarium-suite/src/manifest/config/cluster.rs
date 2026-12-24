//! Cluster provider and kind cluster settings.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ClusterName;

/// The cluster provider.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ClusterProvider {
    /// Create a disposable kind cluster.
    #[default]
    Kind,
    /// Use an existing cluster from the current kubeconfig.
    Existing,
}

/// Kind cluster configuration.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)]
pub struct ClusterConfig {
    /// The cluster provider.
    #[serde(default)]
    pub provider: ClusterProvider,
    /// The cluster name. Astrarium only deletes clusters with this name or the
    /// `astrarium-` prefix.
    #[serde(default = "default_cluster_name")]
    pub name: ClusterName,
    /// The kind configuration file, relative to the repository root.
    pub kind_config: Option<PathBuf>,
    /// Where to write the cluster kubeconfig. Relative paths are resolved
    /// against the repository root.
    #[serde(default = "default_kubeconfig")]
    pub kubeconfig: PathBuf,
    /// Reuse an existing cluster with the configured name.
    #[serde(default)]
    pub reuse: bool,
    /// Keep the cluster after a successful run.
    #[serde(default)]
    pub keep: bool,
    /// Override the kind node image.
    pub node_image: Option<String>,
    /// Check that every selected app image and explicit kind node image
    /// exists in the configured registry mirrors before creating a cluster.
    ///
    /// Kind node images come from `cluster.node_image` or explicit
    /// `nodes[].image` entries in `cluster.kind_config`. If node images are
    /// missing or partial, Astrarium warns that kind's default node image was
    /// not checked and still checks the explicit images and selected apps.
    /// This internal operation is disabled by default; it is intended for a
    /// later release to replace repository-specific CI preflight scripts.
    #[serde(default)]
    pub preflight_images: bool,
    /// Pre-pull explicit kind node images through the configured registry
    /// mirrors on the host and retag them to their original references before
    /// creating a cluster.
    ///
    /// Requires `cluster.node_image` or an explicit `nodes[].image` on every
    /// node in `cluster.kind_config`; missing or partial node images fail
    /// before cluster creation. This internal operation is disabled by default
    /// and is intended for a later release to replace repository-specific CI
    /// image preparation scripts.
    #[serde(default)]
    pub prepull_host_images: bool,
}

fn default_cluster_name() -> ClusterName {
    ClusterName::new("astrarium").expect("astrarium is a static cluster name")
}

fn default_kubeconfig() -> PathBuf {
    PathBuf::from(".astrarium/kubeconfig")
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            provider: ClusterProvider::Kind,
            name: default_cluster_name(),
            kind_config: None,
            kubeconfig: default_kubeconfig(),
            reuse: false,
            keep: false,
            node_image: None,
            preflight_images: false,
            prepull_host_images: false,
        }
    }
}
