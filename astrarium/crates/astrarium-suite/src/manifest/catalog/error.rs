//! Errors raised while reading or converting the YAML catalogues.

use std::io;
use std::path::PathBuf;

use thiserror::Error;
use yaml_serde::Error as YamlError;

use crate::ValueError;

/// An error while reading or converting a YAML catalogue.
#[derive(Debug, Error)]
#[must_use]
pub enum CatalogError {
    /// A catalogue could not be read.
    #[error("failed to read catalog {path}: {source}")]
    Read {
        /// The catalogue path.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// A catalogue is not valid YAML or does not match the expected shape.
    #[error("failed to parse catalog {path}: {source}")]
    Parse {
        /// The catalogue path.
        path: PathBuf,
        /// The YAML parser error.
        #[source]
        source: YamlError,
    },
    /// A catalogue path escapes the project root.
    #[error("catalog path {path:?} escapes the project root")]
    PathEscape {
        /// The offending path.
        path: PathBuf,
    },
    /// A catalogue declares the same name more than once.
    #[error("duplicate catalog {kind} {name:?}")]
    Duplicate {
        /// The kind of declaration, for example `application`.
        kind: &'static str,
        /// The duplicated name.
        name: String,
    },
    /// Catalog mode does not select an e2e metadata source.
    #[error(
        "catalog mode requires [catalog].e2e (legacy central metadata) or [catalog].e2e_file (per-application metadata)"
    )]
    MissingE2eSource,
    /// Catalog mode selects both a legacy central file and per-application
    /// e2e files.
    #[error("catalog mode cannot set both [catalog].e2e and [catalog].e2e_file")]
    ConflictingE2eSource,
    /// The per-application e2e metadata path is not a safe relative path.
    #[error("catalog e2e_file {path:?} must be a relative path without parent or root components")]
    InvalidE2eFilePath {
        /// The rejected path.
        path: PathBuf,
    },
    /// A per-application e2e metadata file declares an app that does not use
    /// its source directory.
    #[error("e2e file {path} declares unknown application {app:?} for its source directory")]
    UnknownE2eApplication {
        /// The unknown application name.
        app: String,
        /// The e2e metadata file path.
        path: PathBuf,
    },
    /// The merged e2e metadata has no applications.
    #[error(
        "no e2e applications found for {catalog}; add per-application entries under [catalog].e2e_file or configure a legacy [catalog].e2e file"
    )]
    EmptyE2e {
        /// The production catalogue path.
        catalog: PathBuf,
    },
    /// An e2e app has no application in the production catalogue.
    #[error("e2e app {app:?} has no application in {catalog}")]
    MissingApplication {
        /// The e2e app name.
        app: String,
        /// The production catalogue path.
        catalog: PathBuf,
    },
    /// A catalogue application references a project that is not declared.
    #[error("catalog application {app:?} references unknown project {project:?}")]
    MissingProject {
        /// The application name.
        app: String,
        /// The missing project.
        project: String,
    },
    /// An applicationSet element has neither an element-level nor an
    /// applicationSet-level project.
    #[error(
        "catalog applicationSet {application_set:?} element {element:?} has no project; set element.project or applicationSet.project"
    )]
    MissingApplicationSetProject {
        /// The applicationSet name.
        application_set: String,
        /// The element (application) name.
        element: String,
    },
    /// An e2e app requires another app that the e2e catalogue does not declare.
    #[error("e2e app {app:?} requires {required:?}, which is not declared in the e2e catalog")]
    MissingE2eApp {
        /// The app that declares the requirement.
        app: String,
        /// The missing prerequisite.
        required: String,
    },
    /// An application has no destination namespace and its project cannot
    /// supply one.
    #[error(
        "application {app:?} has no destination namespace and project {project:?} has no destinations"
    )]
    MissingNamespace {
        /// The application name.
        app: String,
        /// The project name.
        project: String,
    },
    /// A destination namespace is the wildcard, which is not a real namespace.
    #[error(
        "application {app:?} has no concrete destination namespace; the application destination or project {project:?} uses \"*\""
    )]
    WildcardNamespace {
        /// The application name.
        app: String,
        /// The project name.
        project: String,
    },
    /// An application source directory does not exist.
    #[error("catalog application {app:?} source {path} does not exist")]
    MissingSource {
        /// The application name.
        app: String,
        /// The missing source path.
        path: PathBuf,
    },
    /// An application source has neither a Helm chart nor a Kustomization.
    #[error("catalog application {app:?} source {path} has neither Chart.yaml nor a kustomization")]
    UnknownRenderer {
        /// The application name.
        app: String,
        /// The source path.
        path: PathBuf,
    },
    /// An e2e app declares an invalid extra manifest path.
    #[error(
        "e2e app {app:?} extra_manifests entry {path:?} must be a non-empty repository-relative path without `.` or `..` components"
    )]
    InvalidExtraManifest {
        /// The e2e app name.
        app: String,
        /// The rejected path.
        path: PathBuf,
    },
    /// A Kustomize application declares an upgrade test, which needs Helm.
    #[error("e2e app {app:?} uses a Kustomize source; upgrade tests require Helm")]
    UpgradeNotHelm {
        /// The e2e app name.
        app: String,
    },
    /// An upgrade test uses an unknown security profile.
    #[error("e2e app {app:?} upgrade.security_profile must be restricted or none (got {value:?})")]
    InvalidUpgradeProfile {
        /// The e2e app name.
        app: String,
        /// The rejected profile.
        value: String,
    },
    /// A catalogue value is not a valid Kubernetes name or duration.
    #[error(transparent)]
    Value(#[from] ValueError),
}
