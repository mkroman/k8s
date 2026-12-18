//! GitHub Actions environment and event-file access.

use std::io;
use std::path::PathBuf;

use serde_json::Value;
use thiserror::Error;

/// The GitHub Actions context used for `--github` diff resolution.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitHubContext {
    pub(crate) event_name: Option<String>,
    pub(crate) base_ref: Option<String>,
    pub(crate) event_path: Option<PathBuf>,
}

impl GitHubContext {
    /// Reads the context from the process environment.
    pub(crate) fn from_env() -> Self {
        Self {
            event_name: environment_string("GITHUB_EVENT_NAME"),
            base_ref: environment_string("GITHUB_BASE_REF"),
            event_path: std::env::var_os("GITHUB_EVENT_PATH")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
        }
    }

    /// Reads and parses the event JSON named by `GITHUB_EVENT_PATH`.
    pub(crate) fn read_event(&self) -> Result<Value, EventError> {
        let path = self.event_path.as_ref().ok_or(EventError::MissingPath)?;
        let source = std::fs::read_to_string(path).map_err(|source| EventError::Read {
            path: path.clone(),
            source,
        })?;
        serde_json::from_str(&source).map_err(|source| EventError::Parse {
            path: path.clone(),
            source,
        })
    }
}

fn environment_string(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// An error reading the GitHub event payload.
#[derive(Debug, Error)]
pub(crate) enum EventError {
    /// `GITHUB_EVENT_PATH` is not set.
    #[error("GITHUB_EVENT_PATH is not set")]
    MissingPath,
    /// The event file could not be read.
    #[error("cannot read {path}: {source}")]
    Read {
        /// The event file path.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The event file is not valid JSON.
    #[error("cannot parse {path}: {source}")]
    Parse {
        /// The event file path.
        path: PathBuf,
        /// The underlying JSON error.
        #[source]
        source: serde_json::Error,
    },
}
