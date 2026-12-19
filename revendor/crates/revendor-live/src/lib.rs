//! Lossless live-file adapters for `revendor`.
//!
//! This crate locates and edits image references, versions, and workflow
//! environment variables in hand-maintained files without reserializing YAML.
//! Every edit is a set of non-overlapping span replacements over one
//! immutable source snapshot, and adapters reparse the result to verify that
//! only the intended scalar values changed.
//!
//! Public modules expose the semantic adapters (`adapters`), repository
//! discovery (`discovery`), lossless edits (`edit`), errors (`error`), YAML
//! location and editing (`yaml`), OCI references (`oci`), version formats
//! (`version`), digests (`digest`), recipes (`recipe`), and validation
//! (`validation`).

pub mod adapters;
pub mod digest;
pub mod discovery;
pub mod edit;
pub mod error;
pub mod oci;
pub mod recipe;
pub mod validation;
pub mod version;
pub mod yaml;

pub use adapters::{
    HelmArtifactHubImageEntry, HelmArtifactHubImageObserved, HelmArtifactHubImageRequest,
    HelmArtifactHubImagesObserved, HelmArtifactHubImagesRequest, HelmChartAppVersionObserved,
    HelmChartAppVersionRequest, HelmValuesImageObserved, HelmValuesImageRequest,
    HelmValuesVersionObserved, HelmValuesVersionRequest, ImageRefFileObserved, ImageRefFileRequest,
    WorkflowEnvLayout, WorkflowEnvScope, WorkflowImageEnvObserved, WorkflowImageEnvRequest,
    helm_artifacthub_image, helm_artifacthub_images, helm_chart_app_version, helm_values_image,
    helm_values_version, image_ref_file, workflow_image_env,
};
pub use digest::{Digest, DigestError};
pub use discovery::{
    DependencySourceSpec, DiscoveredDeclaration, DiscoveredDependency, DiscoveredOccurrence,
    Discovery, DiscoveryError, discover,
};
pub use edit::{EditError, EditOutcome, EditSet, Span, SpanEdit};
pub use error::{LiveError, Result};
pub use oci::{
    ImageTag, ImageTagError, ImageUpdate, ImageUpdateError, OciReference, OciReferenceError,
};
pub use recipe::{RecipeError, recipe_hash};
pub use version::{VersionFormat, VersionFormatError, compare_semver, parse_semver};
pub use yaml::{
    BlockScalarNode, BlockScalarStyle, Chomping, MappingNode, ResolvedNode, ScalarEntry,
    ScalarNode, ScalarStyle, SequenceNode, YamlDocument, YamlError, YamlPath, verify_scalar,
};
