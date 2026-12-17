//! The top-level `astrarium.toml` document, loading and root resolution.
//!
//! The document model and loading live in `manifest`; path resolution lives in
//! the `paths` child module.

mod manifest;
mod paths;

pub use manifest::Manifest;
