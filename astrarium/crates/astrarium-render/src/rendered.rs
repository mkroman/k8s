//! Rendered chart results and generated default versions.

use std::path::PathBuf;

use semver::Version;
use serde_json::Value;

use astrarium_suite::manifest::RendererKind;
use astrarium_suite::{AppName, ChartVersion, ContentHash};

/// The version used for generated wrapper charts when no version is supplied.
///
/// It is deliberately a valid, ordinary semantic version so that it can be
/// used as the exact `targetRevision` of an Argo CD Application.
#[must_use]
pub const fn default_chart_version() -> ChartVersion {
    ChartVersion::new(Version::new(0, 0, 0))
}

/// A rendered and packaged chart.
#[derive(Clone, Debug)]
pub struct RenderedApp {
    /// The app name.
    pub app: AppName,
    /// The renderer that produced the chart.
    pub renderer: RendererKind,
    /// The chart name.
    pub chart_name: String,
    /// The chart version.
    pub chart_version: ChartVersion,
    /// The packaged `.tgz` path.
    pub chart_path: PathBuf,
    /// The merged Helm values, passed as `valuesObject`.
    pub values: Value,
    /// A hash of the chart and values, used in diagnostics and tests.
    pub content_hash: ContentHash,
    /// The number of rendered Kubernetes objects, when known.
    pub manifest_count: Option<usize>,
}
