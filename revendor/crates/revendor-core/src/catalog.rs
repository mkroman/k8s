//! The `catalog.toml` model.
//!
//! The root re-exports the public types; each leaf owns one concern:
//!
//! - `registry` holds the catalog itself and its validation.
//! - `settings` holds the repository-wide defaults.
//! - `component` holds one vendored component and its breaking-change policy.
//! - `platform` holds the supported upstream protocol families.
//! - `repository` holds platform-qualified repository identities.
//! - `source` holds the byte source, required assertions and preflight checks.
//! - `edit` holds the in-place edits applied to hand-written files.

use thiserror::Error;

use crate::duration::DurationError;

mod component;
mod edit;
mod platform;
mod registry;
mod repository;
mod settings;
mod source;

pub use crate::version::Breaking;
pub use component::{Component, ComponentError};
pub use edit::Edit;
pub use platform::{SourcePlatform, SourcePlatformError};
pub use registry::Catalog;
pub use repository::{RepositoryId, RepositoryIdError};
pub use settings::Settings;
pub use source::{Assertion, Preflight, Source};

/// Errors raised while validating the catalog as a whole.
#[derive(Debug, Error)]
pub enum CatalogError {
    /// The catalog does not declare any components.
    #[error("invalid catalog: the catalog has no components")]
    Empty,
    /// Two components share the same name.
    #[error("invalid catalog: duplicate component {name}")]
    DuplicateComponent {
        /// The duplicated component name.
        name: String,
    },
    /// The publish repository is not in `owner/name` form.
    #[error("invalid catalog: publish_repository {repository:?} must be owner/name")]
    PublishRepository {
        /// The offending repository name.
        repository: String,
    },
    /// A duration setting could not be parsed.
    #[error("invalid catalog: {duration}")]
    Duration {
        /// The duration parser error.
        duration: DurationError,
    },
    /// An edit find template lacks the `{current_version}` placeholder.
    #[error("invalid catalog: edit find template {template:?} must contain {{current_version}}")]
    EditFindTemplate {
        /// The offending find template.
        template: String,
    },
    /// An edit replace template lacks the `{version}` placeholder.
    #[error("invalid catalog: edit replace template {template:?} must contain {{version}}")]
    EditReplaceTemplate {
        /// The offending replace template.
        template: String,
    },
    /// An edit expects zero occurrences.
    #[error("invalid catalog: edit count must be greater than zero")]
    EmptyEditCount,
}

impl From<DurationError> for CatalogError {
    fn from(duration: DurationError) -> Self {
        Self::Duration { duration }
    }
}
