//! Closed semantic adapters for live hand-maintained files.
//!
//! Each adapter parses the current file, verifies one unambiguous target and
//! its expected shape, returns typed observed values plus exact span edits,
//! and re-parses the staged result before returning the outcome.
//!
//! The root re-exports the adapter entry points and request/observed types.
//! Helm adapters live in `helm`, line-oriented image references in
//! `image_ref`, workflow environment adapters in `workflow`, shared YAML shape
//! helpers in `yaml`, and edit staging in `staging`.

mod helm;
mod image_ref;
mod staging;
mod workflow;
mod yaml;

pub use helm::{
    HelmArtifactHubImageEntry, HelmArtifactHubImageObserved, HelmArtifactHubImageRequest,
    HelmArtifactHubImagesObserved, HelmArtifactHubImagesRequest, HelmChartAppVersionObserved,
    HelmChartAppVersionRequest, HelmValuesImageObserved, HelmValuesImageRequest,
    HelmValuesVersionObserved, HelmValuesVersionRequest, helm_artifacthub_image,
    helm_artifacthub_images, helm_chart_app_version, helm_values_image, helm_values_version,
};
pub use image_ref::{ImageRefFileObserved, ImageRefFileRequest, image_ref_file};
pub use workflow::{
    WorkflowEnvLayout, WorkflowEnvScope, WorkflowImageEnvObserved, WorkflowImageEnvRequest,
    workflow_image_env,
};
