//! Renderer and external-tool settings.

use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::default_true;
use crate::{HumanDuration, NamespaceName};

/// Renderer and external-tool settings.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderConfig {
    /// The `helm` executable.
    #[serde(default = "default_helm")]
    pub helm: String,
    /// The `kustomize` executable.
    #[serde(default = "default_kustomize")]
    pub kustomize: String,
    /// The `kind` executable.
    #[serde(default = "default_kind")]
    pub kind: String,
    /// An optional namespace override for `helm template` rendering.
    ///
    /// When unset, the app's namespace is used. The field is nullable rather
    /// than defaulting to `"default"`, so omitting it keeps the app namespace
    /// instead of silently rendering every app into one namespace.
    #[serde(default)]
    pub namespace: Option<NamespaceName>,
    /// The timeout for a single render or package operation.
    #[serde(default = "default_render_timeout")]
    pub timeout: HumanDuration,
    /// Run a local `helm template` render and parse its output before
    /// packaging.
    ///
    /// Helm renderers use the parsed output for the manifest count and content
    /// hash; Kustomize renderers always run `kustomize build`. Nothing is sent
    /// to a cluster, so this is not a server-side dry run.
    #[serde(default = "default_true")]
    pub dry_run: bool,
}

fn default_helm() -> String {
    "helm".to_owned()
}

fn default_kustomize() -> String {
    "kustomize".to_owned()
}

fn default_kind() -> String {
    "kind".to_owned()
}

const fn default_render_timeout() -> HumanDuration {
    HumanDuration::new(Duration::from_secs(600))
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            helm: default_helm(),
            kustomize: default_kustomize(),
            kind: default_kind(),
            namespace: None,
            timeout: default_render_timeout(),
            dry_run: true,
        }
    }
}
