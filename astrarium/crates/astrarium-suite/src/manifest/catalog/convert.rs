//! Conversion of the YAML catalogue entries into native manifest values.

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

pub(in crate::manifest::catalog) use self::app::{AppConversion, CatalogApp};
pub(super) use self::application_set::application_set_applications;
pub(super) use self::namespace::namespace_spec;
pub(super) use self::project::project_spec;
