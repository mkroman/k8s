//! Errors from the upgrade command.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

use astrarium_kube::cluster::ClusterError;
use astrarium_kube::kube::KubeError;
use astrarium_render::RenderError;
use astrarium_suite::manifest::{ManifestError, RendererKind};
use astrarium_suite::{AppName, ValueError};
use astrarium_toolchain::command::CommandError;

use crate::run::RunError;

/// An error from the upgrade command.
#[derive(Debug, Error)]
#[must_use]
pub enum UpgradeError {
    /// The prerequisite suite run failed.
    #[error(transparent)]
    Run(#[from] RunError),
    /// A Kubernetes API request failed.
    #[error(transparent)]
    Kube(#[from] KubeError),
    /// The chart could not be rendered.
    #[error(transparent)]
    Render(#[from] RenderError),
    /// Helm failed.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// The cluster could not be deleted.
    #[error(transparent)]
    Cluster(#[from] ClusterError),
    /// The manifest could not be resolved.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// A manifest value is invalid.
    #[error(transparent)]
    Value(#[from] ValueError),
    /// An app is missing from the manifest.
    #[error("app {0} is not declared in the manifest")]
    MissingApp(String),
    /// The app does not opt into the upgrade test.
    #[error("app {app} has no upgrade test in the manifest")]
    NotConfigured {
        /// The app name.
        app: AppName,
    },
    /// The app's upgrade test is disabled.
    #[error("app {app} upgrade test is disabled")]
    Disabled {
        /// The app name.
        app: AppName,
    },
    /// The generic test only supports Helm charts.
    #[error("app {app} upgrade test requires a Helm chart, not {renderer:?}")]
    NotHelm {
        /// The app name.
        app: AppName,
        /// The configured renderer.
        renderer: RendererKind,
    },
    /// A check failed.
    #[error("{0}")]
    Check(String),
    /// A filesystem operation failed.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
}

impl UpgradeError {
    pub(super) fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        let path: PathBuf = path.into();
        Self::Io { path, source }
    }
}
