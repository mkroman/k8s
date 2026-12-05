//! Suite-wide, cluster, Argo CD, render, telemetry and registry settings.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ClusterName, HumanDuration, NamespaceName};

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

/// kind cluster configuration.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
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
}

/// Argo CD installation and project settings.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArgoCdConfig {
    /// The Kustomize directory that installs the Argo CD controller and repo
    /// server.
    #[serde(default = "default_argocd_install")]
    pub install: PathBuf,
    /// The namespace Argo CD runs in.
    #[serde(default = "default_argocd_namespace")]
    pub namespace: NamespaceName,
    /// The `AppProject` that owns the child Applications.
    #[serde(default = "default_argocd_project")]
    pub project: String,
    /// A stable name used for the local chart repository and Argo CD labels.
    #[serde(default = "default_repo_name")]
    pub repo_name: String,
    /// The in-cluster Kubernetes API server.
    #[serde(default = "default_argocd_server")]
    pub server: String,
    /// How long to wait for the Argo CD control plane.
    #[serde(default = "default_argocd_wait")]
    pub wait_timeout: HumanDuration,
}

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

/// OpenTelemetry export settings.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TelemetryConfig {
    /// Export traces to OTLP.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// The OTLP/gRPC endpoint.
    #[serde(default = "default_otlp_endpoint")]
    pub otlp_endpoint: String,
    /// The `service.name` resource attribute.
    #[serde(default = "default_service_name")]
    pub service_name: String,
    /// The `deployment.environment.name` resource attribute.
    pub environment: Option<String>,
}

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

fn default_cluster_name() -> ClusterName {
    ClusterName::new("astrarium")
        .unwrap_or_else(|_| unreachable!("astrarium is a static cluster name"))
}

fn default_kubeconfig() -> PathBuf {
    PathBuf::from(".astrarium/kubeconfig")
}

fn default_argocd_install() -> PathBuf {
    PathBuf::from("hack/e2e/argocd")
}

fn default_argocd_namespace() -> NamespaceName {
    NamespaceName::new("argocd").unwrap_or_else(|_| unreachable!("argocd is a static namespace"))
}

fn default_argocd_project() -> String {
    "astrarium".to_owned()
}

fn default_repo_name() -> String {
    "astrarium".to_owned()
}

fn default_argocd_server() -> String {
    "https://kubernetes.default.svc".to_owned()
}

const fn default_argocd_wait() -> HumanDuration {
    HumanDuration::new(std::time::Duration::from_secs(600))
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
    HumanDuration::new(std::time::Duration::from_secs(600))
}

fn default_otlp_endpoint() -> String {
    "http://localhost:4317".to_owned()
}

fn default_service_name() -> String {
    "astrarium".to_owned()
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
        }
    }
}

impl Default for ArgoCdConfig {
    fn default() -> Self {
        Self {
            install: default_argocd_install(),
            namespace: default_argocd_namespace(),
            project: default_argocd_project(),
            repo_name: default_repo_name(),
            server: default_argocd_server(),
            wait_timeout: default_argocd_wait(),
        }
    }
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

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            otlp_endpoint: default_otlp_endpoint(),
            service_name: default_service_name(),
            environment: None,
        }
    }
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

#[cfg(test)]
mod tests {
    use super::super::test_support::base_manifest;
    use super::super::{Manifest, ManifestError};

    #[test]
    fn registry_defaults_have_mirrors() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::from_toml_str(&base_manifest(""), dir.path()).unwrap();
        assert_eq!(manifest.registry.mirrors.len(), 4);
        assert_eq!(manifest.registry.mirrors[0].endpoint, "http://{host}:5000");
    }

    #[test]
    fn the_cluster_name_defaults_to_astrarium() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::from_toml_str(&base_manifest(""), dir.path()).unwrap();
        assert_eq!(manifest.cluster.name.as_str(), "astrarium");
    }

    #[test]
    fn an_invalid_cluster_name_is_rejected_at_parse_time() {
        let dir = tempfile::tempdir().unwrap();
        let source = format!("{}\n[cluster]\nname = \"Bad_Name\"\n", base_manifest(""));
        let error = Manifest::from_toml_str(&source, dir.path()).unwrap_err();
        assert!(matches!(error, ManifestError::Parse { .. }), "{error}");
        let message = error.to_string();
        assert!(message.contains("invalid cluster name"), "{message}");
        assert!(message.contains("Bad_Name"), "{message}");
    }
}
