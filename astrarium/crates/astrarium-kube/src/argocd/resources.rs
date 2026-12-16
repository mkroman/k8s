//! Typed Argo CD `v1alpha1` resources.
//!
//! The types model the subset of the Argo CD API Astrarium creates and reads.
//! Unknown fields are ignored when deserializing, while manifests are built
//! from the native `astrarium.toml` types instead of untyped JSON.

mod application;
mod project;

pub use application::{
    Application, ApplicationDestination, ApplicationSource, ApplicationSourceHelm, ApplicationSpec,
    ApplicationStatus, ApplicationSyncPolicy, AutomatedSync, HealthStatus, OperationState,
    SyncRetry, SyncRetryBackoff, SyncStatus,
};
pub use project::{AppProject, AppProjectSpec, ResourceKind};

/// The Argo CD API group.
pub const ARGOCD_GROUP: &str = "argoproj.io";
/// The Argo CD API version.
pub const ARGOCD_VERSION: &str = "v1alpha1";
/// The annotation that controls the Application sync wave.
pub const SYNC_WAVE_ANNOTATION: &str = "argocd.argoproj.io/sync-wave";
