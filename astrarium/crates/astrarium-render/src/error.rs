//! Rendering errors.

use std::path::PathBuf;

use thiserror::Error;

use astrarium_suite::documents::DocumentError;
use astrarium_suite::manifest::ManifestError;
use astrarium_suite::types::ValueError;

/// An error while rendering or packaging a chart.
#[derive(Debug, Error)]
pub enum RenderError {
    /// An external command failed.
    #[error(transparent)]
    Command(#[from] astrarium_toolchain::command::CommandError),
    /// The manifest could not be resolved.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// A filesystem operation failed.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// YAML output could not be parsed.
    #[error("invalid rendered YAML: {0}")]
    Yaml(#[from] yaml_serde::Error),
    /// Rendered YAML is not a sequence of Kubernetes objects.
    #[error(transparent)]
    Document(#[from] DocumentError),
    /// JSON values could not be serialized.
    #[error("invalid values JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// A Helm chart is malformed.
    #[error("invalid Helm chart at {path}: {message}")]
    Chart {
        /// The chart path.
        path: PathBuf,
        /// The problem.
        message: String,
    },
    /// A values file is not a YAML mapping.
    #[error("invalid values {path}: {message}")]
    Values {
        /// The values file, or `<inline>` for inline values.
        path: String,
        /// The problem.
        message: String,
    },
    /// A source directory required by the request does not exist.
    #[error("render source {path} does not exist")]
    MissingSource {
        /// The missing path.
        path: PathBuf,
    },
    /// The renderer is not supported.
    #[error("unsupported renderer: {0}")]
    Unsupported(String),
    /// A host address override is invalid.
    #[error("invalid chart repository host {value:?}: {message}")]
    Host {
        /// The rejected host.
        value: String,
        /// The problem.
        message: String,
    },
    /// The chart repository HTTP server could not bind its socket.
    #[error("failed to start the chart repository server on {address}: {source}")]
    Listen {
        /// The bind address.
        address: String,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// A generated value is invalid.
    #[error(transparent)]
    ValueError(#[from] ValueError),
}

impl RenderError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
