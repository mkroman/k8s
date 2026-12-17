//! Suite-wide, cluster, Argo CD, render, telemetry and registry settings.
//!
//! Each configuration section lives in its own child module and is re-exported
//! here so existing paths stay stable. Suite-wide project settings and Helm
//! repositories live in `model`.

mod argocd;
mod cluster;
mod model;
mod registry;
mod render;
mod telemetry;

#[cfg(test)]
mod tests;

pub use argocd::ArgoCdConfig;
pub use cluster::{ClusterConfig, ClusterProvider};
pub(crate) use model::default_true;
pub use model::{HelmRepository, ProjectConfig};
pub use registry::{HOST_PLACEHOLDER, RegistryConfig, RegistryMirror};
pub use render::RenderConfig;
pub use telemetry::TelemetryConfig;
