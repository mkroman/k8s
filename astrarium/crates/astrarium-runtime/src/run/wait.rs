//! Application, CRD and probe waits for the suite orchestrator.
//!
//! The waits have independent polling policies, so each lives in its own leaf:
//! Application progress and crash-loop detection in `application`, cluster
//! `CustomResourceDefinition` readiness in `cluster`, and generic post-sync probe
//! retries in `probe`.

mod application;
mod cluster;
mod probe;

pub(super) use application::wait_for_application;
pub(super) use cluster::wait_for_cluster_crds;
pub(super) use probe::wait_for_probe;
