//! Errors from the run orchestrator.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

use astrarium_kube::argocd::{ArgoError, InstallError};
use astrarium_kube::cluster::ClusterError;
use astrarium_kube::kube::KubeError;
use astrarium_kube::probe::ProbeError;
use astrarium_render::RenderError;
use astrarium_suite::manifest::ManifestError;
use astrarium_suite::{AppName, ProjectName, ValueError};

use astrarium_observability::diagnostics::DiagnosticsError;

/// An error from the run orchestrator.
#[derive(Debug, Error)]
#[must_use]
pub enum RunError {
    /// The cluster could not be created or deleted.
    #[error(transparent)]
    Cluster(#[from] ClusterError),
    /// A manifest path or reference is invalid.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// A chart could not be rendered.
    #[error(transparent)]
    Render(#[from] RenderError),
    /// Argo CD could not be installed.
    #[error(transparent)]
    Install(#[from] InstallError),
    /// An Argo CD resource could not be built or applied.
    #[error(transparent)]
    Argo(#[from] ArgoError),
    /// A Kubernetes API request failed.
    #[error(transparent)]
    Kube(#[from] KubeError),
    /// A generic probe failed.
    #[error(transparent)]
    Probe(#[from] ProbeError),
    /// Diagnostics could not be collected.
    #[error(transparent)]
    Diagnostics(#[from] DiagnosticsError),
    /// An app did not become healthy.
    #[error("app {app} failed: {message}")]
    AppFailed {
        /// The app name.
        app: AppName,
        /// A human-readable failure message.
        message: String,
    },
    /// A manifest value is invalid.
    #[error(transparent)]
    ValueError(#[from] ValueError),
    /// One or more images failed registry mirror preflight checks.
    #[error("image preflight failed for {count} image(s):\n{failures}")]
    ImagePreflight {
        /// The number of failed images.
        count: usize,
        /// One formatted line per failed image.
        failures: String,
    },
    /// One or more host images could not be pre-pulled through the mirror.
    #[error("host image pre-pull failed for {count} image(s):\n{failures}")]
    ImagePrepull {
        /// The number of failed images.
        count: usize,
        /// One formatted line per failed image.
        failures: String,
    },
    /// The suite configuration cannot satisfy a run precondition.
    #[error("{0}")]
    Config(String),
    /// A filesystem operation failed.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
    /// An app has no rendered chart.
    #[error("app {0} has no rendered chart")]
    MissingChart(AppName),
    /// An app is missing from the manifest.
    #[error("app {0} is not declared in the manifest")]
    MissingApp(String),
    /// A namespace is missing from the manifest.
    #[error("namespace {0} is not declared in the manifest")]
    MissingNamespace(String),
    /// A project is missing from the manifest.
    #[error("project {0} is not declared in the manifest")]
    MissingProject(ProjectName),
}

impl RunError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        let path: PathBuf = path.into();
        Self::Io { path, source }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_error_keeps_app_name() {
        let error = RunError::AppFailed {
            app: AppName::new("demo").expect("valid app name"),
            message: "boom".to_owned(),
        };
        assert!(error.to_string().contains("demo"));
    }
}
