//! Chart rendering and the local Helm chart repository.
//!
//! Astrarium turns every app in the suite into a Helm chart that Argo CD can
//! pull from an ephemeral HTTP repository:
//!
//! - a Helm app is copied to a temporary directory, its dependencies are
//!   built there, and the chart is packaged unchanged so Helm templating and
//!   Helm hooks keep working;
//! - a Kustomize app is rendered with `kustomize build` and wrapped in a tiny
//!   Helm chart whose template only copies the pre-rendered manifests.
//!
//! Values are merged as JSON, not as strings, so booleans and numbers survive
//! when they are sent to Argo CD as `source.helm.valuesObject`. The merge order
//! is: chart defaults (implicit, never read here),
//! [`RenderValues::common_values`], [`RenderValues::values_files`], then
//! [`RenderValues::inline_values`].
//!
//! The crate owns only rendering: external command execution, host discovery
//! and credential redaction live in `astrarium-toolchain`, and the suite model
//! plus Kubernetes document splitting live in `astrarium-suite`.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod chart;
mod error;
mod helm;
mod kustomize;
mod output;
mod rendered;
mod renderer;
mod repository;
mod request;
mod values;

#[cfg(test)]
pub(crate) mod testing;

pub use chart::{ChartDependency, ChartMetadata};
pub use error::RenderError;
pub use helm::{HelmHome, HelmRenderer, RetryPolicy};
pub use kustomize::{
    KustomizeRenderer, WRAPPER_CHART_TEMPLATE, WrapperChart, wrapper_chart_name,
    write_wrapper_chart,
};
pub use output::manifest_count;
pub use rendered::{RenderedApp, default_chart_version};
pub use renderer::{ChartRenderer, Renderers};
pub use repository::{
    ChartRepositoryServer, HttpChartRepository, ServedChartRepository, resolve_host,
};
pub use request::{RenderRequest, RenderToolchain, RenderValues};
pub use values::{load_values_file, merge_values, merged_values};
