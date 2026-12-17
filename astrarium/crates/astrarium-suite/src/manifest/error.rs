//! Errors raised while reading, parsing or validating a manifest.

use std::io;
use std::path::PathBuf;

use thiserror::Error;
use toml::de::Error as TomlError;

use super::catalog::CatalogError;
use crate::ValueError;

/// An error while reading, parsing or validating an Astrarium manifest.
#[derive(Debug, Error)]
#[must_use]
pub enum ManifestError {
    /// The manifest could not be read.
    #[error("failed to read manifest {path}: {source}")]
    Read {
        /// The manifest path.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The manifest is not valid TOML or does not match the schema.
    #[error("failed to parse manifest {path}: {source}")]
    Parse {
        /// The manifest path.
        path: PathBuf,
        /// The TOML parser error.
        #[source]
        source: TomlError,
    },
    /// The manifest parsed but is semantically invalid.
    #[error("invalid manifest: {message}")]
    Invalid {
        /// A human-readable explanation.
        message: String,
    },
    /// A name is not a valid Kubernetes name.
    #[error(transparent)]
    Name(#[from] ValueError),
    /// A name is declared more than once.
    #[error("duplicate {kind} {name:?}")]
    Duplicate {
        /// The kind of declaration, for example `app`.
        kind: &'static str,
        /// The duplicated name.
        name: String,
    },
    /// A reference points at a declaration that does not exist.
    #[error("unknown {kind} {name:?} referenced by {context}")]
    Unknown {
        /// The kind of declaration, for example `project`.
        kind: &'static str,
        /// The missing name.
        name: String,
        /// The declaration that contains the reference.
        context: String,
    },
    /// The app dependency graph contains a cycle.
    #[error("dependency cycle: {path}")]
    Cycle {
        /// The cycle, rendered as `a -> b -> a`.
        path: String,
    },
    /// A path escapes the project root.
    #[error("path {path:?} escapes the project root")]
    PathEscape {
        /// The offending path.
        path: PathBuf,
    },
    /// A file or directory required by the manifest does not exist.
    #[error("required path {path:?} does not exist ({context})")]
    MissingPath {
        /// The missing path.
        path: PathBuf,
        /// The declaration that requires it.
        context: String,
    },
    /// A YAML catalogue could not be read or converted.
    #[error(transparent)]
    Catalog(#[from] CatalogError),
}

impl ManifestError {
    /// Builds an [`ManifestError::Invalid`] with a human-readable message.
    pub(super) fn invalid(message: impl Into<String>) -> Self {
        let message: String = message.into();
        Self::Invalid { message }
    }
}
