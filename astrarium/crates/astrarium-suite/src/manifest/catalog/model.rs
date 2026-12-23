//! Serde models for the YAML catalogues.
//!
//! These types mirror the production `apps/values.yaml` and optional legacy
//! e2e metadata files. They are private to the adapter; the conversion step
//! maps them onto the native manifest types.

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;

use super::super::config::default_true;
use super::config::CatalogUpgradeDefaults;

/// The production catalogue. Chart-wide keys such as `repository` and
/// `argocdNamespace` are intentionally ignored; only the project, namespace,
/// application and applicationSet lists are imported.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct ValuesCatalog {
    #[serde(default)]
    pub(super) projects: Vec<CatalogProject>,
    #[serde(default)]
    pub(super) namespaces: Vec<CatalogNamespace>,
    #[serde(default)]
    pub(super) applications: Vec<CatalogApplication>,
    #[serde(default, rename = "applicationSets")]
    pub(super) application_sets: Vec<CatalogApplicationSet>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogProject {
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: Option<String>,
    #[serde(default)]
    pub(super) destinations: Vec<CatalogDestination>,
    #[serde(default, rename = "sourceRepos")]
    pub(super) source_repositories: Vec<String>,
    #[serde(default, rename = "clusterResourceWhitelist")]
    pub(super) cluster_resource_whitelist: Option<Vec<CatalogResourceKind>>,
    #[serde(default, rename = "clusterResourceBlacklist")]
    pub(super) cluster_resource_blacklist: Option<Vec<CatalogResourceKind>>,
    #[serde(default, rename = "namespaceResourceWhitelist")]
    pub(super) namespace_resource_whitelist: Option<Vec<CatalogResourceKind>>,
    #[serde(default, rename = "namespaceResourceBlacklist")]
    pub(super) namespace_resource_blacklist: Option<Vec<CatalogResourceKind>>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogDestination {
    #[serde(default)]
    pub(super) server: Option<String>,
    #[serde(default)]
    pub(super) name: Option<String>,
    pub(super) namespace: String,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogResourceKind {
    #[serde(default)]
    pub(super) group: String,
    pub(super) kind: String,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogNamespace {
    pub(super) name: String,
    #[serde(default)]
    pub(super) labels: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) annotations: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogApplication {
    pub(super) name: String,
    pub(super) project: String,
    #[serde(default)]
    pub(super) destination: Option<CatalogDestination>,
    pub(super) source: CatalogSource,
    #[serde(default)]
    pub(super) annotations: BTreeMap<String, String>,
    #[serde(default, rename = "syncPolicy")]
    pub(super) sync_policy: Option<CatalogSyncPolicy>,
    #[serde(default)]
    pub(super) e2e: Option<E2eApp>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogApplicationSet {
    pub(super) name: String,
    #[serde(default)]
    pub(super) project: Option<String>,
    pub(super) source: CatalogApplicationSetSource,
    pub(super) elements: Vec<CatalogApplicationSetElement>,
    #[serde(default, rename = "syncPolicy")]
    pub(super) sync_policy: Option<CatalogSyncPolicy>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogApplicationSetSource {
    pub(super) path: String,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogApplicationSetElement {
    pub(super) name: String,
    #[serde(default)]
    pub(super) project: Option<String>,
    #[serde(default)]
    pub(super) namespace: Option<String>,
    #[serde(rename = "valueFile")]
    pub(super) value_file: PathBuf,
    #[serde(default)]
    pub(super) e2e: Option<E2eApp>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogSource {
    pub(super) path: String,
    #[serde(default)]
    pub(super) helm: Option<CatalogHelm>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogHelm {
    #[serde(default, rename = "valueFiles")]
    pub(super) value_files: Vec<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogSyncPolicy {
    #[serde(default)]
    pub(super) automated: Option<CatalogAutomated>,
    #[serde(default, rename = "syncOptions")]
    pub(super) sync_options: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogAutomated {
    #[serde(default)]
    pub(super) prune: bool,
    #[serde(default, rename = "selfHeal")]
    pub(super) self_heal: bool,
}

/// A legacy e2e metadata catalogue.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct E2eCatalog {
    #[serde(default)]
    pub(super) helm_repositories: Vec<CatalogHelmRepository>,
    #[serde(default)]
    pub(super) defaults: E2eDefaults,
    pub(super) apps: BTreeMap<String, E2eApp>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
pub(super) struct E2eDefaults {
    #[serde(default)]
    pub(super) upgrade: CatalogUpgradeDefaults,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogHelmRepository {
    pub(super) name: String,
    pub(super) url: String,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct E2eApp {
    #[serde(default)]
    pub(super) requires: Vec<String>,
    #[serde(default)]
    pub(super) resources: Vec<CatalogResourceRef>,
    #[serde(default)]
    pub(super) prometheus_targets: Option<CatalogPrometheusTargets>,
    #[serde(default)]
    pub(super) timeout_seconds: Option<u64>,
    #[serde(default)]
    pub(super) requires_fresh_image: bool,
    #[serde(default)]
    pub(super) requires_containerd_config: bool,
    #[serde(default)]
    pub(super) stale_probe_resources: Option<CatalogStaleProbeResources>,
    #[serde(default)]
    pub(super) retry_limit: Option<u32>,
    #[serde(default)]
    pub(super) upgrade: Option<CatalogUpgrade>,
    /// Explicit opt-in for the shared probe contract checks. The generated
    /// values schema and CI checks consume it; the native manifest model no
    /// longer carries a probe flag because the run orchestrator does not use
    /// one.
    #[serde(default)]
    #[allow(dead_code)]
    pub(super) probe: bool,
    /// Extra manifest paths retained from the legacy e2e metadata. The
    /// catalog adapter keeps them for schema/documentation completeness;
    /// runtime consumption is unchanged and ignores this list.
    #[serde(default)]
    #[allow(dead_code)]
    pub(super) extra_manifests: Vec<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogUpgrade {
    #[serde(default = "default_true")]
    pub(super) enabled: bool,
    #[serde(default)]
    pub(super) from_values: Vec<PathBuf>,
    #[serde(default)]
    pub(super) container: Option<String>,
    #[serde(default, alias = "dataPath")]
    pub(super) data_path: Option<String>,
    #[serde(default, alias = "timeoutSeconds")]
    pub(super) timeout_seconds: Option<u64>,
    #[serde(default, alias = "securityProfile")]
    pub(super) security_profile: Option<String>,
    #[serde(default, alias = "verifyPvcRetention")]
    pub(super) verify_pvc_retention: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogResourceRef {
    #[serde(rename = "apiVersion")]
    pub(super) api_version: String,
    pub(super) kind: String,
    #[serde(default)]
    pub(super) namespace: Option<String>,
    pub(super) name: String,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogPrometheusTargets {
    pub(super) namespace: String,
    pub(super) service: String,
    pub(super) port: u16,
    #[serde(default)]
    pub(super) jobs: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub(super) struct CatalogStaleProbeResources {
    pub(super) namespace: String,
    #[serde(default)]
    pub(super) resource_names: Vec<String>,
    #[serde(default)]
    pub(super) pod_label_selectors: Vec<String>,
}
