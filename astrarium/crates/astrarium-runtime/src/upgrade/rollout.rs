//! The disposable Helm rollout behind the generic in-cluster upgrade test.
//!
//! A rollout installs the chart with the pinned previous values, restarts it
//! with the current values and checks the result through [`super::checks`].
//! [`super::names`] derives the namespace, release and marker names, and
//! [`super::helm`] runs Helm against the target cluster. The rollout
//! orchestration lives in `perform`; marker helpers live in `marker` and chart
//! preparation lives in `prepare`.

mod marker;
mod perform;
mod prepare;

#[cfg(test)]
pub(super) use perform::UpgradeOutcome;
pub(super) use perform::{Rollout, RolloutTarget, perform_upgrade};
