//! Read-only adapter for the repository's YAML app-of-apps catalogues.
//!
//! The native `astrarium.toml` mode remains the default. A suite can opt in to
//! this adapter with a `[catalog]` table; Astrarium then reads the production
//! `apps/values.yaml` plus chart-local e2e metadata files (or a legacy central
//! e2e metadata file), converts the application and applicationSet entries
//! into the native [`ProjectSpec`], [`NamespaceSpec`] and [`AppSpec`] values,
//! and runs the normal manifest validation afterwards.
//!
//! The adapter is read-only. It never deploys the production `apps` chart and
//! never writes the catalogues.

mod config;
mod convert;
mod error;
mod index;
mod load;
mod model;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

pub use self::config::{CatalogConfig, CatalogDefaults, CatalogUpgradeDefaults};
pub use self::error::CatalogError;
pub(super) use self::load::load;
pub use self::model::{
    CatalogPrometheusTargets, CatalogResourceRef, CatalogStaleProbeResources, CatalogUpgrade,
    E2eApp, E2eFile,
};

/// Generates the JSON schema for the production `apps/values.yaml` catalogue.
///
/// The schema is emitted as JSON Schema 2020-12 via
/// [`schemars::generate::SchemaSettings::draft2020_12`].
#[must_use]
pub fn values_catalog_schema() -> serde_json::Value {
    let mut generator = schemars::generate::SchemaSettings::draft2020_12().into_generator();
    generator
        .root_schema_for::<model::ValuesCatalog>()
        .to_value()
}

/// Generates the JSON schema for chart-local e2e metadata files.
///
/// The schema is emitted as JSON Schema 2020-12, matching the values schema.
#[must_use]
pub fn e2e_file_schema() -> serde_json::Value {
    let mut generator = schemars::generate::SchemaSettings::draft2020_12().into_generator();
    generator.root_schema_for::<E2eFile>().to_value()
}
