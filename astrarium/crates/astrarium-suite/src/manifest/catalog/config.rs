//! The optional `[catalog]` configuration table.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The optional `[catalog]` table in `astrarium.toml`.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogConfig {
    /// Repository-relative path to the production app-of-apps values file.
    pub apps: PathBuf,
    /// Repository-relative path to the e2e application metadata file.
    pub e2e: PathBuf,
    /// A Helm values file shared by every imported app, merged before the
    /// app's own value files. The e2e suite uses it for `global.e2e` probe
    /// defaults.
    #[serde(default)]
    pub common_values: Option<PathBuf>,
}
