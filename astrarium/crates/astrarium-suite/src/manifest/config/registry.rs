//! Registry mirror configuration.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::default_true;

/// Registry mirror configuration.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegistryConfig {
    /// Mount containerd mirror configuration into kind nodes.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// The host address reachable from kind nodes, or `auto`.
    #[serde(default = "default_registry_host")]
    pub host: String,
    /// One pull-through cache per upstream registry.
    #[serde(default = "default_registry_mirrors")]
    pub mirrors: Vec<RegistryMirror>,
}

/// The placeholder in [`RegistryMirror::endpoint`] that is replaced with the
/// resolved host address.
pub const HOST_PLACEHOLDER: &str = "{host}";

/// A pull-through cache for one upstream registry.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegistryMirror {
    /// The upstream registry host, for example `docker.io`.
    pub upstream: String,
    /// The mirror endpoint. `{host}`, when present, is replaced with the
    /// resolved host address.
    pub endpoint: String,
    /// Treat the endpoint path as the registry API root instead of appending
    /// `/v2`. Use this for a path-prefixed proxy such as
    /// `https://registry.example.com/v2/docker.io`.
    #[serde(default)]
    pub override_path: bool,
    /// Fall back to the upstream registry when every mirror fails. When false,
    /// the generated `hosts.toml` omits `server` and the proxy is
    /// authoritative.
    #[serde(default = "default_true")]
    pub fallback: bool,
}

fn default_registry_host() -> String {
    "auto".to_owned()
}

fn default_registry_mirrors() -> Vec<RegistryMirror> {
    vec![
        RegistryMirror {
            upstream: "docker.io".to_owned(),
            endpoint: "http://{host}:5000".to_owned(),
            override_path: false,
            fallback: true,
        },
        RegistryMirror {
            upstream: "quay.io".to_owned(),
            endpoint: "http://{host}:5001".to_owned(),
            override_path: false,
            fallback: true,
        },
        RegistryMirror {
            upstream: "ghcr.io".to_owned(),
            endpoint: "http://{host}:5002".to_owned(),
            override_path: false,
            fallback: true,
        },
        RegistryMirror {
            upstream: "registry.k8s.io".to_owned(),
            endpoint: "http://{host}:5003".to_owned(),
            override_path: false,
            fallback: true,
        },
    ]
}

impl Default for RegistryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            host: default_registry_host(),
            mirrors: default_registry_mirrors(),
        }
    }
}
