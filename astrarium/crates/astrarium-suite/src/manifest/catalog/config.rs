//! The optional `[catalog]` configuration table and shared defaults.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::manifest::HelmRepository;

/// The optional `[catalog]` table in `astrarium.toml`.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogConfig {
    /// Repository-relative path to the production app-of-apps values file.
    pub apps: PathBuf,
    /// Optional repository-relative path to a legacy central e2e metadata
    /// file. Mutually exclusive with [`CatalogConfig::e2e_file`].
    #[serde(default)]
    pub e2e: Option<PathBuf>,
    /// Optional path relative to each application's source directory that
    /// holds chart-local e2e metadata (for example `tests/e2e.yaml`).
    /// Mutually exclusive with [`CatalogConfig::e2e`].
    #[serde(default)]
    pub e2e_file: Option<PathBuf>,
    /// A Helm values file shared by every imported app, merged before the
    /// app's own value files. The e2e suite uses it for `global.e2e` probe
    /// defaults.
    #[serde(default)]
    pub common_values: Option<PathBuf>,
    /// Defaults inherited by catalogued applications.
    #[serde(default)]
    pub defaults: CatalogDefaults,
    /// Helm repositories that must be registered before dependency builds.
    #[serde(default)]
    pub helm_repositories: Vec<HelmRepository>,
}

/// Catalog-wide application defaults.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogDefaults {
    /// Defaults inherited by application upgrade tests.
    #[serde(default)]
    pub upgrade: CatalogUpgradeDefaults,
}

/// Default values for catalogued application upgrade tests.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogUpgradeDefaults {
    /// The Helm install, upgrade and rollout timeout in seconds.
    #[serde(default, alias = "timeoutSeconds")]
    pub timeout_seconds: Option<u64>,
    /// The pod security profile to assert: `restricted` or `none`.
    #[serde(default, alias = "securityProfile")]
    pub security_profile: Option<String>,
    /// Require the `PersistentVolumeClaims` to survive `helm uninstall`.
    #[serde(default, alias = "verifyPvcRetention")]
    pub verify_pvc_retention: Option<bool>,
}
