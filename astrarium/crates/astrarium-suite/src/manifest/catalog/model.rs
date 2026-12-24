//! Serde models for the YAML catalogues.
//!
//! These types mirror the production `apps/values.yaml`, chart-local
//! `tests/e2e.yaml` files and optional legacy central e2e metadata files.
//! Catalogue models are private to the adapter; the e2e metadata model is
//! public so the suite can generate and validate its schema. All e2e metadata
//! structs deny unknown fields, and the generated JSON Schema 2020-12 marks
//! every structural object with `additionalProperties: false`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;

use super::super::config::default_true;
use super::config::CatalogUpgradeDefaults;
use crate::HelmRepositoryUrl;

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

/// A legacy central e2e metadata catalogue.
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
    pub(super) url: HelmRepositoryUrl,
}

/// A chart-local e2e metadata file keyed by Application name.
///
/// Unknown top-level and entry fields are rejected.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct E2eFile {
    /// Application names mapped to their e2e opt-in metadata.
    pub applications: BTreeMap<String, E2eApp>,
}

/// E2e metadata for one Application. Unknown fields are rejected.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct E2eApp {
    /// Other opted-in Applications that must be healthy first.
    #[serde(default)]
    pub requires: Vec<String>,
    /// Kubernetes objects that must exist after the Application is healthy.
    #[serde(default)]
    pub resources: Vec<CatalogResourceRef>,
    /// Prometheus targets that must be up after the Application is healthy.
    #[serde(default)]
    pub prometheus_targets: Option<CatalogPrometheusTargets>,
    /// Override the per-app wait timeout in seconds.
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    /// The probe needs an image that is absent from every node.
    #[serde(default)]
    pub requires_fresh_image: bool,
    /// The probe requires the kind containerd configuration.
    #[serde(default)]
    pub requires_containerd_config: bool,
    /// Resources that must be removed before a cold-image redeploy.
    #[serde(default)]
    pub stale_probe_resources: Option<CatalogStaleProbeResources>,
    /// Override the sync retry limit for this Application.
    #[serde(default)]
    pub retry_limit: Option<u32>,
    /// Optional in-cluster upgrade test definition.
    #[serde(default)]
    pub upgrade: Option<CatalogUpgrade>,
    /// Explicit opt-in for the shared probe contract checks. The generated
    /// schema and CI checks consume it; the native manifest model has no probe
    /// flag because the run orchestrator does not use one.
    #[serde(default)]
    #[allow(dead_code)]
    pub probe: bool,
    /// Extra manifest paths retained from the legacy e2e metadata. The catalog
    /// adapter keeps them for schema/documentation completeness; runtime
    /// consumption is unchanged and ignores this list.
    #[serde(default)]
    #[allow(dead_code)]
    pub extra_manifests: Vec<PathBuf>,
}

/// Optional in-cluster upgrade test metadata (Helm sources only; Kustomize
/// Applications with an upgrade block are rejected by the catalog adapter).
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogUpgrade {
    /// Whether the upgrade test is enabled. Defaults to true.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Values merged for the baseline deployment, relative to the source.
    #[serde(default)]
    pub from_values: Vec<PathBuf>,
    /// Container that owns the persistence marker.
    #[serde(default)]
    pub container: Option<String>,
    /// Directory inside the container for the persistence marker.
    #[serde(default, alias = "dataPath")]
    pub data_path: Option<String>,
    /// Override the upgrade timeout in seconds.
    #[serde(default, alias = "timeoutSeconds")]
    pub timeout_seconds: Option<u64>,
    /// Override the pod security profile: `restricted` or `none`.
    #[serde(default, alias = "securityProfile")]
    pub security_profile: Option<String>,
    /// Override whether PVCs must survive `helm uninstall`.
    #[serde(default, alias = "verifyPvcRetention")]
    pub verify_pvc_retention: Option<bool>,
}

/// A Kubernetes object that must exist after the Application is healthy.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogResourceRef {
    /// The object's API version.
    #[serde(rename = "apiVersion")]
    pub api_version: String,
    /// The object's kind.
    pub kind: String,
    /// Optional object namespace.
    #[serde(default)]
    pub namespace: Option<String>,
    /// The object's name.
    pub name: String,
}

/// Prometheus targets that must be up after the Application is healthy.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogPrometheusTargets {
    /// Namespace of the Prometheus service.
    pub namespace: String,
    /// Prometheus service name.
    pub service: String,
    /// Prometheus service port.
    pub port: u16,
    /// Job labels whose targets must all be up.
    #[serde(default)]
    pub jobs: Vec<String>,
}

/// Resources removed before a cold-image redeploy.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogStaleProbeResources {
    /// Namespace containing the stale resources.
    pub namespace: String,
    /// Resource names such as `daemonset/cleanup`.
    #[serde(default)]
    pub resource_names: Vec<String>,
    /// Pod label selectors to delete.
    #[serde(default)]
    pub pod_label_selectors: Vec<String>,
}
