//! Semantic validation of the native manifest.
//!
//! The semantic rules live in `semantic`, and on-disk path validation lives in
//! `files` so the semantic checks stay independent of the filesystem.

mod files;
mod semantic;
