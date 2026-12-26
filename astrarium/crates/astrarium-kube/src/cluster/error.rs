//! Cluster lifecycle errors.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

use astrarium_toolchain::command::CommandError;

/// An error from cluster lifecycle management.
#[derive(Debug, Error)]
#[must_use]
pub enum ClusterError {
    /// A required executable is missing.
    #[error("required executable {program:?} is not available")]
    MissingTool {
        /// The executable name.
        program: String,
    },
    /// An external command failed.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// The kubeconfig could not be written.
    #[error("failed to write kubeconfig {path}: {source}")]
    Kubeconfig {
        /// The kubeconfig path.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// A filesystem operation failed.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The registry mirror configuration could not be prepared.
    #[error("failed to prepare registry mirror configuration: {0}")]
    Registry(String),
    /// The kind configuration could not be read or generated.
    #[error("invalid kind configuration: {0}")]
    KindConfig(String),
    /// The cluster name is not a valid kind cluster name.
    #[error("invalid cluster name {name:?}: {reason}")]
    InvalidName {
        /// The rejected name.
        name: String,
        /// The validation rule that failed.
        reason: &'static str,
    },
    /// The Docker daemon could not be reached or a node exec failed.
    #[error("Docker API error: {0}")]
    Docker(String),
    /// A host image could not be pre-pulled, tagged or inspected.
    #[error("host image error: {0}")]
    Image(String),
    /// A node does not have the containerd configuration Astrarium requires.
    #[error("containerd configuration check failed for {node}: {message}")]
    Containerd {
        /// The kind node container.
        node: String,
        /// The failed setting.
        message: String,
    },
    /// The cluster is in an unexpected state.
    #[error("{0}")]
    State(String),
    /// Astrarium refused to delete a cluster it does not own.
    #[error(
        "refusing to delete cluster {0:?}: Astrarium only deletes clusters named \"astrarium\" or prefixed with \"astrarium-\""
    )]
    NotOwned(String),
}

impl ClusterError {
    pub(super) fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        let path: PathBuf = path.into();
        Self::Io { path, source }
    }
}
