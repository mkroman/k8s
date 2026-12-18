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

mod config;
mod convert;
mod error;
mod index;
mod load;
mod model;
mod snapshot;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

pub use self::config::CatalogConfig;
pub use self::error::CatalogError;
pub(super) use self::load::load;
pub use self::snapshot::{CatalogChanges, CatalogSnapshot};
