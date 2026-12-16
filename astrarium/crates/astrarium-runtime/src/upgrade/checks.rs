//! Pod readiness, security-profile and PVC checks for the upgrade test.
//!
//! Pod readiness polling lives in `pods`; container selection, the restricted
//! security-profile check and PVC snapshots live in `assertions`.

mod assertions;
mod pods;

pub(super) use assertions::{check_restricted, container_name, pvc_snapshot};
pub(super) use pods::{wait_for_ready_pod, wait_for_replacement_pod};
