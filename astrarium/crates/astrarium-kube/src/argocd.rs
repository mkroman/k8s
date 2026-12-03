//! Typed Argo CD resources and the resources Astrarium applies.
//!
//! Astrarium creates `Namespace`, `AppProject` and `Application` objects
//! directly instead of bootstrapping the production `apps` chart. The
//! Application and AppProject types model the Argo CD `v1alpha1` API surface
//! Astrarium uses; status fields are typed so tests and diagnostics do not
//! have to index into untyped JSON.
//!
//! Every object is applied through [`crate::kube::KubeApi`] with server-side
//! apply, so the same code path works against a real cluster and a fake in
//! tests.

mod apply;
mod build;
mod error;
mod install;
mod resources;

pub use apply::{apply_app_project, apply_application, apply_namespace};
pub use build::{
    DEFAULT_DESTINATION_SERVER, PublishedChart, app_project, application, application_annotations,
    application_for_manifest, namespace, sync_wave, sync_wave_for_depth,
};
pub use error::ArgoError;
pub use install::{InstallError, install_argo_cd};
pub use resources::{
    ARGOCD_GROUP, ARGOCD_VERSION, AppProject, AppProjectSpec, Application, ApplicationDestination,
    ApplicationSource, ApplicationSourceHelm, ApplicationSpec, ApplicationStatus,
    ApplicationSyncPolicy, AutomatedSync, HealthStatus, OperationState, ResourceKind,
    SYNC_WAVE_ANNOTATION, SyncRetry, SyncRetryBackoff, SyncStatus,
};
