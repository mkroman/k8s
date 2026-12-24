//! The native `astrarium.toml` manifest.
//!
//! The manifest is the single source of truth for an Astrarium suite. It
//! describes the namespaces and Argo CD projects Astrarium creates, the
//! applications it renders and deploys, and the cluster and telemetry settings
//! used for a run.
//!
//! A suite can either declare projects, namespaces and applications natively
//! or opt into the read-only YAML catalogue adapter with a `[catalog]` table.
//! The adapter imports the repository's existing app-of-apps catalogues before
//! validation and never deploys the production `apps` chart.
//!
//! The root re-exports the public types; each leaf owns one concern:
//!
//! - `document` holds the top-level document; its `paths` leaf resolves manifest
//!   paths.
//! - `error` holds the manifest error type.
//! - `app` holds application specs, renderer options, upgrade tests and probe
//!   expectations.
//! - `catalog` holds the read-only YAML catalogue adapter.
//! - `config` holds suite, cluster, Argo CD, render and telemetry settings.
//! - `graph` holds application dependency ordering and depth.
//! - `paths` holds lexical path normalization.
//! - `project` holds Argo CD projects, namespaces and resource kinds.
//! - `validate` holds semantic validation of the native manifest.

mod app;
mod catalog;
mod config;
mod document;
mod error;
mod graph;
mod paths;
mod project;
mod validate;

#[cfg(test)]
mod test_support;

pub use crate::{HelmRepositoryUrl, HelmRepositoryUrlError};
pub use app::{
    AppSpec, HelmOptions, KustomizeOptions, PrometheusTargets, RendererKind, ResourceRef,
    StaleProbeResources, SyncPolicySpec, UpgradeSecurityProfile, UpgradeSpec,
    default_upgrade_timeout,
};
pub use catalog::{
    CatalogConfig, CatalogDefaults, CatalogError, CatalogPrometheusTargets, CatalogResourceRef,
    CatalogStaleProbeResources, CatalogUpgrade, CatalogUpgradeDefaults, E2eApp, E2eFile,
    e2e_file_schema, values_catalog_schema,
};
pub use config::{
    ArgoCdConfig, ClusterConfig, ClusterProvider, HOST_PLACEHOLDER, HelmRepository, ProjectConfig,
    RegistryConfig, RegistryMirror, RenderConfig, TelemetryConfig,
};
pub use document::Manifest;
pub use error::ManifestError;
pub use paths::{is_kustomization_dir, kind_overlay, normalize_lexically};
pub use project::{NamespaceSpec, ProjectDestination, ProjectSpec, ResourceKind};
