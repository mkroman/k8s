//! Process execution, credential redaction and chart rendering for Astrarium.
//!
//! This crate owns the external toolchain boundary: the [`command`] module runs
//! `helm`, `kustomize` and `kind`, [`redact`] keeps credentials out of logs and
//! diagnostics, [`host`] resolves the address Astrarium advertises, and
//! [`render`] turns suite apps into packaged Helm charts served by an
//! in-process chart repository. The domain model and the shared [`BoxFuture`]
//! alias live in `astrarium-suite`; the Kubernetes and Docker runtimes live in
//! `astrarium-kube` and `astrarium-core`, which re-export these modules so
//! existing paths keep working.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod command;
pub mod host;
pub mod redact;
pub mod render;

pub use astrarium_suite::BoxFuture;
pub use command::{
    CommandError, CommandOutput, CommandRunner, CommandSpec, RealCommandRunner, Tool,
};
pub use render::{
    ChartDependency, ChartMetadata, ChartRenderer, ChartRepositoryServer, HelmHome, HelmRenderer,
    HttpChartRepository, KustomizeRenderer, RenderError, RenderRequest, RenderToolchain,
    RenderValues, RenderedApp, Renderers, RetryPolicy, ServedChartRepository,
    WRAPPER_CHART_TEMPLATE, WrapperChart, default_chart_version, load_values_file, manifest_count,
    merge_values, merged_values, resolve_host, split_kubernetes_documents, wrapper_chart_name,
    write_wrapper_chart,
};
