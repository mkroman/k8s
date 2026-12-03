//! The `catalog.toml` model.
//!
//! The root re-exports the public types; each leaf owns one concern:
//!
//! - `registry` holds the catalog itself and its validation.
//! - `settings` holds the repository-wide defaults.
//! - `component` holds one vendored component and its breaking-change policy.
//! - `source` holds the byte source, required assertions and preflight checks.
//! - `edit` holds the in-place edits applied to hand-written files.

mod component;
mod edit;
mod registry;
mod settings;
mod source;

pub use component::{Breaking, Component};
pub use edit::Edit;
pub use registry::Catalog;
pub use settings::Settings;
pub use source::{Assertion, Preflight, Source};
