//! Read-only adapter for the repository's YAML app-of-apps catalogues.
//!
//! The native `astrarium.toml` mode remains the default. A suite can opt in to
//! this adapter with a `[catalog]` table; Astrarium then reads the production
//! `apps/values.yaml` and the e2e `hack/e2e/apps.yaml`, converts the
//! application and applicationSet entries into the native [`ProjectSpec`],
//! [`NamespaceSpec`] and [`AppSpec`] values, and runs the normal manifest
//! validation afterwards.
//!
//! The adapter is read-only. It never deploys the production `apps` chart and
//! never writes the catalogues.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod convert;
mod error;
mod index;
mod load;
mod model;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

pub use self::error::CatalogError;
pub(super) use self::load::load;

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
