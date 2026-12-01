//! Applications, upgrade tests and their per-app options.

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::default_true;
use crate::types::{AppName, HumanDuration, NamespaceName, ProjectName, Revision, ValueError};

/// An application in the suite.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AppSpec {
    /// The application name.
    pub name: AppName,
    /// The destination namespace.
    pub namespace: NamespaceName,
    /// The owning AppProject. Defaults to the app name.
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
    /// The app carries a PostSync probe in its chart.
    #[serde(default)]
    pub probe: bool,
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

/// An optional upgrade test.
///
/// The generic in-cluster test installs the chart into a separate
/// `<namespace>-rollout` namespace with Helm, upgrades it, restarts its pods
/// and checks that a marker written below [`UpgradeSpec::data_path`] and its
/// PersistentVolumeClaims survive.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpgradeSpec {
    /// Whether the upgrade test is enabled. An `upgrade` table opts in by
    /// default.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Values merged after the app's current values for the initial
    /// deployment, relative to the app's `source`. Use this to pin the
    /// previous image or configuration; the upgrade then applies the current
    /// values.
    #[serde(default)]
    pub from_values: Vec<PathBuf>,
    /// A Git revision to deploy before the current working tree.
    pub from_revision: Option<Revision>,
    /// The container that owns `data_path`. Defaults to the first container.
    pub container: Option<String>,
    /// An absolute directory inside the container for the persistence marker.
    /// When unset, the test does not write or read a marker.
    pub data_path: Option<String>,
    /// The Helm install, upgrade and rollout timeout in seconds.
    #[serde(default = "default_upgrade_timeout")]
    pub timeout_seconds: u64,
    /// The pod security profile to assert.
    #[serde(default)]
    pub security_profile: UpgradeSecurityProfile,
    /// Require the PersistentVolumeClaims to survive `helm uninstall`.
    #[serde(default = "default_true")]
    pub verify_pvc_retention: bool,
}

/// The pod security profile asserted by the upgrade test.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UpgradeSecurityProfile {
    /// The restricted profile: non-root, read-only root filesystem, no
    /// privilege escalation, `RuntimeDefault` seccomp and all capabilities
    /// dropped.
    #[default]
    Restricted,
    /// Do not assert a pod security profile.
    None,
}

/// The default upgrade-test timeout in seconds.
#[must_use]
pub const fn default_upgrade_timeout() -> u64 {
    600
}

/// Resources that must be removed before a cold-image probe can run.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StaleProbeResources {
    /// The namespace that contains the resources.
    pub namespace: NamespaceName,
    /// Resources such as `daemonset/spegel-cleanup`.
    #[serde(default)]
    pub resource_names: Vec<String>,
    /// Pod label selectors to delete.
    #[serde(default)]
    pub pod_label_selectors: Vec<String>,
}

/// A concrete Kubernetes object that must exist after an app is healthy.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceRef {
    /// The API version, for example `apps/v1` or `v1`.
    pub api_version: String,
    /// The kind.
    pub kind: String,
    /// The namespace, or `None` for cluster-scoped objects.
    pub namespace: Option<NamespaceName>,
    /// The object name.
    pub name: String,
}

/// Prometheus targets that must be up after an app is healthy.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrometheusTargets {
    /// The namespace of the Prometheus service.
    pub namespace: NamespaceName,
    /// The Prometheus service name.
    pub service: String,
    /// The Prometheus HTTP port.
    pub port: u16,
    /// The `job` label values that must all have an `up` target.
    pub jobs: Vec<String>,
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
        match &self.project {
            Some(project) => Ok(project.clone()),
            None => ProjectName::new(self.name.as_str()),
        }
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

fn default_retry_limit() -> u32 {
    20
}

fn default_retry_backoff() -> HumanDuration {
    HumanDuration::new(std::time::Duration::from_secs(5))
}

fn default_retry_max_duration() -> HumanDuration {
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
