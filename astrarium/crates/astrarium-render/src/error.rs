//! Rendering errors.

use std::io;
use std::path::PathBuf;

use serde_json::Error as JsonError;
use thiserror::Error;
use yaml_serde::Error as YamlError;

use astrarium_suite::documents::DocumentError;
use astrarium_suite::manifest::ManifestError;
use astrarium_suite::{HelmRepositoryUrl, ValueError};
use astrarium_toolchain::command::CommandError;

/// An error while rendering or packaging a chart.
#[derive(Debug, Error)]
#[must_use]
pub enum RenderError {
    /// An external command failed.
    #[error(transparent)]
    Command(#[from] CommandError),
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
        source: io::Error,
    },
    /// YAML output could not be parsed.
    #[error("invalid rendered YAML: {0}")]
    Yaml(#[from] YamlError),
    /// Rendered YAML is not a sequence of Kubernetes objects.
    #[error(transparent)]
    Document(#[from] DocumentError),
    /// JSON values could not be serialized.
    #[error("invalid values JSON: {0}")]
    Json(#[from] JsonError),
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
    /// Two Helm repositories share a name but point to different URLs.
    #[error(
        "Helm repository name {name:?} is already registered for {}; refusing to replace it with {}",
        registered_url.redacted(),
        url.redacted()
    )]
    RepositoryConflict {
        /// The conflicting repository name.
        name: String,
        /// The URL already registered under the name.
        registered_url: Box<HelmRepositoryUrl>,
        /// The conflicting URL that was requested.
        url: Box<HelmRepositoryUrl>,
    },
    /// The chart repository HTTP server could not bind its socket.
    #[error("failed to start the chart repository server on {address}: {source}")]
    Listen {
        /// The bind address.
        address: String,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// A generated value is invalid.
    #[error(transparent)]
    ValueError(#[from] ValueError),
}

impl RenderError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        let path: PathBuf = path.into();
        Self::Io { path, source }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_conflict_displays_and_debugs_redacted_urls() {
        let error = RenderError::RepositoryConflict {
            name: "demo".to_owned(),
            registered_url: Box::new(
                HelmRepositoryUrl::new(
                    "https://user:secret@one.example.test/charts?token=abc#frag",
                )
                .expect("url"),
            ),
            url: Box::new(
                HelmRepositoryUrl::new("https://other:password@two.example.test/charts?token=def")
                    .expect("url"),
            ),
        };
        for rendered in [error.to_string(), format!("{error:?}")] {
            for secret in ["user", "secret", "other", "password", "token", "abc", "def"] {
                assert!(!rendered.contains(secret), "{rendered}");
            }
            assert!(
                rendered.contains("https://one.example.test/charts"),
                "{rendered}"
            );
            assert!(
                rendered.contains("https://two.example.test/charts"),
                "{rendered}"
            );
        }
    }
}
