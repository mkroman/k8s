//! Suite planning.
//!
//! A plan is the set of apps a run should deploy. Apps can be selected
//! explicitly or as the whole suite; Git-backed change selection lives in
//! `astrarium-selection`, which builds on this module's plan model.

mod build;
mod model;

pub use build::{build_plan, select_all, select_explicit};
pub use model::{
    Plan, PlanError, PlannedApp, PreviousResults, PreviousRunStatus, SelectionReason,
    SelectionRequest,
};
