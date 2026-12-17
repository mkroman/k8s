//! Typed Argo CD `v1alpha1` resources.
//!
//! The types model the subset of the Argo CD API Astrarium creates and reads.
//! Unknown fields are ignored when deserializing, while manifests are built
//! from the native `astrarium.toml` types instead of untyped JSON.

mod application;
mod constants;
mod project;

pub use application::{
    Application, ApplicationDestination, ApplicationSource, ApplicationSourceHelm, ApplicationSpec,
    ApplicationStatus, ApplicationSyncPolicy, AutomatedSync, HealthStatus, OperationState,
    SyncRetry, SyncRetryBackoff, SyncStatus,
};
pub use constants::{ARGOCD_GROUP, ARGOCD_VERSION, SYNC_WAVE_ANNOTATION};
pub use project::{AppProject, AppProjectSpec, ResourceKind};
