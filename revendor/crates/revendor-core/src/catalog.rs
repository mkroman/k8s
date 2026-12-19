//! The `catalog.toml` model.
//!
//! The root re-exports the public types; each leaf owns one concern:
//!
//! - `registry` holds the catalog itself and its validation.
//! - `settings` holds the repository-wide defaults.
//! - `component` holds one vendored component and its breaking-change policy.
//! - `group` holds configured update groups.
//! - `managers` holds live dependency manager selection.
//! - `dependency` holds live dependency version sources.
//! - `declaration` holds live dependency declarations and local proofs.
//! - `platform` holds the supported upstream protocol families.
//! - `repository` holds platform-qualified repository identities.
//! - `source` holds the byte source, required assertions and preflight checks.
//! - `edit` holds the in-place edits applied to hand-written files.
//! - `error` holds the catalog-wide validation error.

mod component;
mod declaration;
mod dependency;
mod edit;
mod error;
mod group;
mod managers;
mod platform;
mod registry;
mod repository;
mod settings;
mod source;

pub(crate) use declaration::valid_dependency_name;
pub(crate) use managers::valid_dotted_id;

pub use crate::version::Breaking;
pub use component::{Component, ComponentError};
pub use declaration::{Declaration, ProofConfig};
pub use dependency::DependencySource;
pub use edit::Edit;
pub use error::CatalogError;
pub use group::Group;
pub use managers::Managers;
pub use platform::{SourcePlatform, SourcePlatformError};
pub use registry::Catalog;
pub use repository::{RepositoryId, RepositoryIdError};
pub use settings::{DependencyBump, DependencySettings, Settings};
pub use source::{Assertion, Preflight, Source};
