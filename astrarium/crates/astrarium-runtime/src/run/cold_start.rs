//! Cold-start preparation before the suite deploys its Applications.
//!
//! Orchestration lives in `prepare`; image resolution and stale probe cleanup
//! have independent responsibilities in their own leaves.

mod image;
mod prepare;
mod stale;

pub(super) use prepare::prepare_cold_start_apps;
