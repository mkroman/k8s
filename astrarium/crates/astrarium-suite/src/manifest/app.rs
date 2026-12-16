//! Application specs and their renderer and sync-policy options.
//!
//! Upgrade-test configuration lives in the `upgrade` child module and
//! post-sync or probe expectations live in `expectations`; their public types
//! are re-exported here so existing paths stay stable.

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod expectations;
mod upgrade;

use super::config::default_true;
use crate::{AppName, HumanDuration, NamespaceName, ProjectName, ValueError};

pub use expectations::{PrometheusTargets, ResourceRef, StaleProbeResources};
pub use upgrade::{UpgradeSecurityProfile, UpgradeSpec, default_upgrade_timeout};

/// An application in the suite.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AppSpec {
    /// The application name.
    pub name: AppName,
    /// The destination namespace.
    pub namespace: NamespaceName,
    /// The owning `AppProject`. Defaults to the app name.
    pub project: Option<ProjectName>,
    /// The chart or Kustomize directory, relative to the repository root.
    pub source: PathBuf,
    /// Extra repository-relative paths that select this app when they change.
    ///
    /// Use this when `source` is a narrower directory than the files it
    /// consumes, for example a Kustomize overlay below a larger base tree.
    #[serde(default)]
    pub watch: Vec<PathBuf>,
    /// How the source is rendered.
    #[serde(default)]
    pub renderer: RendererKind,
    /// Helm values files, relative to `source` and merged in listed order
    /// after `common_values`.
    #[serde(default)]
    pub values: Vec<PathBuf>,
    /// A values file shared by several apps, merged before `values`.
    pub common_values: Option<PathBuf>,
    /// Inline Helm values, merged after the values files.
    #[serde(default)]
    pub inline_values: BTreeMap<String, serde_json::Value>,
    /// Apps that must be healthy first.
    #[serde(default)]
    pub requires: Vec<AppName>,
    /// Optional upgrade test definition.
    pub upgrade: Option<UpgradeSpec>,
    /// The app's probe needs an image that is absent from every node.
    #[serde(default)]
    pub requires_fresh_image: bool,
    /// The app's probe requires the kind containerd configuration, including
    /// the mirror `config_path` and isolated content sharing.
    #[serde(default)]
    pub requires_containerd_config: bool,
    /// Resources that must be removed before a cold-image redeploy.
    pub stale_probe_resources: Option<StaleProbeResources>,
    /// Objects that must exist after the app is healthy.
    #[serde(default)]
    pub resources: Vec<ResourceRef>,
    /// Prometheus targets that must all be up after the app is healthy.
    pub prometheus_targets: Option<PrometheusTargets>,
    /// Override the per-app wait timeout in seconds.
    pub timeout_seconds: Option<u64>,
    /// Argo CD sync policy.
    #[serde(default)]
    pub sync_policy: SyncPolicySpec,
    /// Extra Application annotations, for example a custom sync wave.
    #[serde(default)]
    pub annotations: BTreeMap<String, String>,
    /// Helm-specific options.
    #[serde(default)]
    pub helm: HelmOptions,
    /// Kustomize-specific options.
    #[serde(default)]
    pub kustomize: KustomizeOptions,
}

/// How an application source is rendered.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RendererKind {
    /// Render a Helm chart.
    #[default]
    Helm,
    /// Render a Kustomize directory and wrap it in a chart.
    Kustomize,
}

/// Argo CD sync policy settings.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SyncPolicySpec {
    /// Enable automated sync.
    #[serde(default = "default_true")]
    pub automated: bool,
    /// Prune resources removed from the source.
    #[serde(default = "default_true")]
    pub prune: bool,
    /// Self-heal drift.
    #[serde(default = "default_true")]
    pub self_heal: bool,
    /// Argo CD sync options such as `ServerSideApply=true`.
    #[serde(default)]
    pub sync_options: Vec<String>,
    /// The number of sync retries.
    #[serde(default = "default_retry_limit")]
    pub retry_limit: u32,
    /// The initial retry backoff.
    #[serde(default = "default_retry_backoff")]
    pub retry_backoff: HumanDuration,
    /// The maximum retry backoff.
    #[serde(default = "default_retry_max_duration")]
    pub retry_max_duration: HumanDuration,
}

impl Default for SyncPolicySpec {
    fn default() -> Self {
        Self {
            automated: true,
            prune: true,
            self_heal: true,
            sync_options: Vec::new(),
            retry_limit: default_retry_limit(),
            retry_backoff: default_retry_backoff(),
            retry_max_duration: default_retry_max_duration(),
        }
    }
}

/// Helm-specific application options.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HelmOptions {
    /// The Helm release name. Defaults to the app name.
    pub release_name: Option<String>,
}

/// Kustomize-specific application options.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KustomizeOptions {
    /// Extra arguments passed to `kustomize build`.
    #[serde(default)]
    pub build_args: Vec<String>,
}

impl AppSpec {
    /// Returns the project name, defaulting to the app name.
    ///
    /// # Errors
    ///
    /// Returns [`ValueError`] if the app name is not a valid project name. App
    /// names and project names share the same DNS-label rules, so this only
    /// fails for manifests that bypassed name validation.
    pub fn project_name(&self) -> Result<ProjectName, ValueError> {
        self.project.as_ref().map_or_else(
            || ProjectName::new(self.name.as_str()),
            |project| Ok(project.clone()),
        )
    }

    /// Returns the Helm release name, defaulting to the app name.
    #[must_use]
    pub fn release_name(&self) -> &str {
        self.helm
            .release_name
            .as_deref()
            .unwrap_or_else(|| self.name.as_str())
    }
}

const fn default_retry_limit() -> u32 {
    20
}

const fn default_retry_backoff() -> HumanDuration {
    HumanDuration::new(std::time::Duration::from_secs(5))
}

const fn default_retry_max_duration() -> HumanDuration {
    HumanDuration::new(std::time::Duration::from_secs(300))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::Manifest;
    use super::super::test_support::base_manifest;

    #[test]
    fn parses_containerd_requirement_and_watch_paths() {
        let dir = tempfile::tempdir().unwrap();
        let source = base_manifest("").replace(
            "source = \"alpha\"",
            "source = \"alpha\"\nwatch = [\"shared\"]\nrequires_containerd_config = true",
        );
        let manifest = Manifest::from_toml_str(&source, dir.path()).unwrap();
        assert_eq!(manifest.apps[0].watch, vec![PathBuf::from("shared")]);
        assert!(manifest.apps[0].requires_containerd_config);
    }
}
