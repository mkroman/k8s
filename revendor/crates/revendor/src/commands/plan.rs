//! Shared planning helpers for `plan`, `outdated`, `update`, `adopt` and `verify`.
//!
//! The root re-exports the shared planning surface; each leaf owns one concern:
//!
//! - `build` stages a change set from a fetched artifact.
//! - `evaluate` classifies one component's upstream position.
//! - `fetch` fetches and verifies the upstream artifact.
//! - `notes` collects release notes for an update.
//! - `pull` applies pull-request policy.
//! - `request` holds the request and policy types.
//! - `run` orchestrates planning and its output.
//! - `target` selects the target version and tag.

mod build;
mod evaluate;
mod fetch;
mod notes;
mod pull;
mod request;
mod run;
mod target;

pub(super) use build::build_changeset;
pub(super) use evaluate::{EvaluationStatus, evaluate};
pub(super) use fetch::{fetch, fetch_cached};
pub(super) use notes::release_notes;
pub(super) use request::PlanRequest;
pub(super) use run::{plan, run};
pub(super) use target::explicit_target;
