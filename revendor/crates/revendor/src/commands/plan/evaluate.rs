//! Upstream position evaluation for one component.
//!
//! The root re-exports the evaluation types and entry point; `evaluation` owns
//! the position model and evaluation logic, and `readiness` owns the candidate
//! readiness checks.

mod evaluation;
mod readiness;

pub(in crate::commands) use evaluation::{EvaluationStatus, evaluate};
