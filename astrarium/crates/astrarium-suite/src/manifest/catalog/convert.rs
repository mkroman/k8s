//! Conversion of the YAML catalogue entries into native manifest values.

use std::path::Path;

mod app;
mod application_set;
mod e2e;
mod namespace;
mod project;
mod source;
mod sync_policy;
mod upgrade;

#[cfg(test)]
mod tests;

use super::index::{Indexed, ProjectIndex};
use super::model::{CatalogApplication, CatalogUpgradeDefaults};

pub(super) use self::application_set::application_set_applications;
pub(super) use self::namespace::namespace_spec;
pub(super) use self::project::project_spec;

/// Shared conversion inputs for the e2e-selected catalogue applications.
pub(super) struct AppConversion<'a> {
    /// Repository root that application sources are resolved against.
    pub(super) root: &'a Path,
    /// Production catalogue path used in missing-application errors.
    pub(super) apps_path: &'a Path,
    /// Defaults inherited by application upgrade tests.
    pub(super) upgrade_defaults: &'a CatalogUpgradeDefaults,
    /// Helm values file shared by every converted application.
    pub(super) common_values: Option<&'a Path>,
    /// Indexed production applications, including applicationSet elements.
    pub(super) applications: &'a Indexed<CatalogApplication>,
    /// Indexed production projects referenced by the applications.
    pub(super) projects: &'a ProjectIndex,
}
