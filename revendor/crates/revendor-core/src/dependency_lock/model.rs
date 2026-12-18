//! The dependency lock schema, loading, canonical serialisation and validation.

// serde generates an empty helper enum while deriving `Deserialize` for the
// fieldless `ImageRefFile {}` struct variant in `OccurrenceLocator`.
#![allow(clippy::empty_enums)]

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::DependencyLockError;
use crate::catalog;
use crate::error::{CoreError, Result as CoreResult};
use crate::path;

/// Schema version of the live dependency lock format written by this tool.
pub const DEPENDENCY_LOCK_FORMAT: u32 = 1;

/// How an occurrence represents the dependency value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Representation {
    /// A plain version string.
    Version,
    /// A full image reference.
    Image,
    /// An image tag.
    Tag,
    /// An image digest.
    Digest,
    /// A commit identifier.
    Commit,
}

/// How an occurrence pins an image, tag, or digest value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PinPolicy {
    /// Pin by tag only.
    Tag,
    /// Pin by tag and digest.
    TagAndDigest,
    /// Pin by digest only.
    Digest,
}

/// An OCI artifact resolved for a dependency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyArtifactLock {
    /// Lock-local artifact name referenced by occurrences.
    pub name: String,
    /// OCI registry host, for example `ghcr.io`.
    pub registry: String,
    /// OCI repository path below the registry.
    pub repository: String,
    /// Resolved OCI tag.
    pub tag: String,
    /// Resolved OCI digest, `sha256:<64 lowercase hex>`.
    pub digest: String,
    /// Optional artifact kind label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// A scalar or image value observed at an occurrence location.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OccurrenceValue {
    /// Raw scalar observed at the location, or the assembled image reference
    /// when one is present. It may be empty when a split tag/digest
    /// observation carries the value.
    #[serde(default)]
    pub raw: String,
    /// Version normalized from the observed value, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// OCI tag component observed in the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// OCI digest component observed in the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

/// Scope within a GitHub Actions workflow file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum WorkflowScope {
    /// The workflow-wide environment.
    Workflow {},
    /// A specific job's environment.
    Job {
        /// Job identifier.
        job: String,
    },
    /// A specific step's environment.
    Step {
        /// Job identifier containing the step.
        job: String,
        /// Step identifier or name within the job.
        step: String,
    },
}

/// Environment variable layout used by a workflow occurrence.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum WorkflowEnvLayout {
    /// A single environment variable holding an inline image reference.
    Inline {
        /// Environment variable holding the image reference.
        env: String,
    },
    /// An image variable plus a separate digest variable.
    SplitImageDigest {
        /// Environment variable holding the image tag or reference.
        image_env: String,
        /// Environment variable holding the image digest.
        digest_env: String,
    },
    /// Separate repository, tag, and digest variables.
    SplitRepositoryTagDigest {
        /// Environment variable holding the image repository.
        repository_env: String,
        /// Environment variable holding the image tag.
        tag_env: String,
        /// Environment variable holding the image digest.
        digest_env: String,
    },
}

impl WorkflowEnvLayout {
    fn problem(&self) -> Option<&'static str> {
        match self {
            Self::Inline { env } => {
                (!valid_env_name(env)).then_some("env must be a valid environment variable name")
            }
            Self::SplitImageDigest {
                image_env,
                digest_env,
            } => {
                if !valid_env_name(image_env) {
                    Some("image_env must be a valid environment variable name")
                } else if !valid_env_name(digest_env) {
                    Some("digest_env must be a valid environment variable name")
                } else if image_env == digest_env {
                    Some("image_env and digest_env must be distinct")
                } else {
                    None
                }
            }
            Self::SplitRepositoryTagDigest {
                repository_env,
                tag_env,
                digest_env,
            } => {
                if !valid_env_name(repository_env) {
                    Some("repository_env must be a valid environment variable name")
                } else if !valid_env_name(tag_env) {
                    Some("tag_env must be a valid environment variable name")
                } else if !valid_env_name(digest_env) {
                    Some("digest_env must be a valid environment variable name")
                } else if repository_env == tag_env
                    || repository_env == digest_env
                    || tag_env == digest_env
                {
                    Some("repository_env, tag_env, and digest_env must be distinct")
                } else {
                    None
                }
            }
        }
    }
}

/// Semantic location of one occurrence without relying on raw regular
/// expressions.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum OccurrenceLocator {
    /// A scalar at a YAML mapping path.
    YamlScalar {
        /// Literal YAML mapping keys; each segment must be non-empty.
        path: Vec<String>,
    },
    /// An entry inside an Artifact Hub block-scalar image annotation.
    ArtifactHubImage {
        /// Literal YAML mapping keys to the annotation block.
        path: Vec<String>,
        /// Entry name inside the block.
        entry: String,
    },
    /// An environment variable in a workflow.
    WorkflowEnv {
        /// Workflow, job, or step scope of the variables.
        scope: WorkflowScope,
        /// Environment variable layout within the scope.
        layout: WorkflowEnvLayout,
    },
    /// A whole file containing a single image reference.
    ImageRefFile {},
}

impl OccurrenceLocator {
    fn problem(&self) -> Option<&'static str> {
        match self {
            Self::YamlScalar { path } => path_problem(path),
            Self::ArtifactHubImage { path, entry } => path_problem(path)
                .or_else(|| (!non_empty(entry)).then_some("artifact-hub entry must not be empty")),
            Self::WorkflowEnv { scope, layout } => scope.problem().or_else(|| layout.problem()),
            Self::ImageRefFile {} => None,
        }
    }
}

impl WorkflowScope {
    fn problem(&self) -> Option<&'static str> {
        match self {
            Self::Workflow {} => None,
            Self::Job { job } => (!non_empty(job)).then_some("workflow job must not be empty"),
            Self::Step { job, step } => {
                if !non_empty(job) {
                    Some("workflow step job must not be empty")
                } else if !non_empty(step) {
                    Some("workflow step name must not be empty")
                } else {
                    None
                }
            }
        }
    }
}

impl OccurrenceValue {
    fn problem(&self) -> Option<&'static str> {
        if self
            .version
            .as_deref()
            .is_some_and(|value| !non_empty(value))
        {
            return Some("observed version must not be empty");
        }
        if self.tag.as_deref().is_some_and(|value| !non_empty(value)) {
            return Some("observed tag must not be empty");
        }
        if let Some(digest) = self.digest.as_deref() {
            if !non_empty(digest) {
                return Some("observed digest must not be empty");
            }
            if !valid_sha256_digest(digest) {
                return Some("observed digest must be sha256:<64 lowercase hex>");
            }
        }
        if self.raw.chars().any(char::is_control) {
            return Some("observed raw contains control characters");
        }
        if !non_empty(&self.raw)
            && self.version.is_none()
            && self.tag.is_none()
            && self.digest.is_none()
        {
            return Some("observed value must contain raw, version, tag, or digest");
        }
        None
    }
}

/// One occurrence of a dependency in a repository file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyOccurrenceLock {
    /// Repository-relative file containing the occurrence.
    pub file: String,
    /// Dotted canonical adapter ID, for example `helm.chart.app-version`.
    ///
    /// Each segment is a lowercase kebab label; there are at least two segments
    /// and at most 96 characters in total.
    pub adapter: String,
    /// Adapter schema version; must be greater than zero.
    pub adapter_version: u32,
    /// Semantic location within the file.
    pub locator: OccurrenceLocator,
    /// How the occurrence represents the dependency value.
    pub representation: Representation,
    /// How the occurrence pins an image, tag, or digest value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<PinPolicy>,
    /// Optional artifact name from [`DependencyLock::artifacts`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    /// Value observed at the location when the lock was written.
    pub observed: OccurrenceValue,
    /// Optional proof basis that validated this occurrence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_basis: Option<String>,
}

/// One local proof recorded for a dependency update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyProofLock {
    /// Dotted proof kind, for example `helm.render`.
    ///
    /// Each segment is a lowercase kebab label; there are at least two segments
    /// and at most 96 characters in total.
    pub kind: String,
    /// Input or basis the proof was evaluated against.
    pub basis: String,
    /// Optional recorded result or details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

/// Verified state for one live dependency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyLock {
    /// Lock schema version.
    pub format: u32,
    /// Version of `revendor` that wrote the lock.
    pub tool_version: String,
    /// Dependency ID.
    pub name: String,
    /// Digest of the declaration recipe, `sha256:<64 lowercase hex>`.
    pub recipe_hash: String,
    /// Status text included in the dependency's updates.
    pub version: String,
    /// Upstream tag or status label included in the dependency's updates.
    pub tag: String,
    /// Human-owned suppression flag; preserved verbatim by the updater.
    #[serde(default)]
    pub hold: bool,
    /// Optional immutable upstream reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
    /// Resolved OCI artifacts.
    #[serde(default)]
    pub artifacts: Vec<DependencyArtifactLock>,
    /// File occurrences edited with the dependency.
    #[serde(default)]
    pub occurrences: Vec<DependencyOccurrenceLock>,
    /// Local proofs recorded for the dependency.
    #[serde(default)]
    pub proofs: Vec<DependencyProofLock>,
}

impl DependencyLock {
    /// Returns the repository-relative lock path for a dependency.
    #[must_use]
    pub fn path_for(lock_dir: &str, dependency: &str) -> String {
        format!("{lock_dir}/{dependency}.toml")
    }

    /// Loads and validates a dependency lock file.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError`] when the file cannot be read or parsed, or when
    /// the lock does not describe `dependency`.
    pub fn load(path: &Path, dependency: &str) -> CoreResult<Self> {
        let path = path.to_path_buf();
        let text = std::fs::read_to_string(&path).map_err(|source| CoreError::Read {
            path: path.clone(),
            source,
        })?;
        let lock: Self =
            toml::from_str(&text).map_err(|source| CoreError::TomlRead { path, source })?;
        lock.validate(dependency)?;
        Ok(lock)
    }

    /// Serialises the lock in canonical TOML.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError`] when the lock cannot be serialised to TOML.
    pub fn to_toml(&self) -> CoreResult<String> {
        let mut text = toml::to_string_pretty(self)?;
        if !text.ends_with('\n') {
            text.push('\n');
        }
        Ok(text)
    }

    /// Checks the lock invariants and that the lock names `dependency`.
    ///
    /// # Errors
    ///
    /// Returns [`DependencyLockError`] when the schema format, name, hash,
    /// artifacts, occurrences, or proofs are invalid.
    pub fn validate(&self, dependency: &str) -> Result<(), DependencyLockError> {
        if self.format != DEPENDENCY_LOCK_FORMAT {
            return Err(DependencyLockError::Format {
                dependency: dependency.to_owned(),
                format: self.format,
                expected: DEPENDENCY_LOCK_FORMAT,
            });
        }
        if !catalog::valid_dependency_name(&self.name) {
            return Err(DependencyLockError::InvalidName {
                dependency: dependency.to_owned(),
                name: self.name.clone(),
            });
        }
        if self.name != dependency {
            return Err(DependencyLockError::WrongDependency {
                dependency: dependency.to_owned(),
                name: self.name.clone(),
            });
        }
        for (field, value) in [
            ("tool_version", self.tool_version.as_str()),
            ("version", self.version.as_str()),
            ("tag", self.tag.as_str()),
        ] {
            if !non_empty(value) {
                return Err(DependencyLockError::EmptyField {
                    dependency: dependency.to_owned(),
                    field,
                });
            }
        }
        if !valid_sha256_digest(&self.recipe_hash) {
            return Err(DependencyLockError::InvalidRecipeHash {
                dependency: dependency.to_owned(),
                recipe_hash: self.recipe_hash.clone(),
            });
        }
        if self
            .source_ref
            .as_deref()
            .is_some_and(|source_ref| !non_empty(source_ref))
        {
            return Err(DependencyLockError::EmptyField {
                dependency: dependency.to_owned(),
                field: "source_ref",
            });
        }
        let artifact_names = self.validate_artifacts(dependency)?;
        self.validate_occurrences(dependency, &artifact_names)?;
        self.validate_proofs(dependency)?;
        Ok(())
    }

    fn validate_artifacts<'a>(
        &'a self,
        dependency: &str,
    ) -> Result<BTreeSet<&'a str>, DependencyLockError> {
        let mut names = BTreeSet::new();
        for artifact in &self.artifacts {
            for (field, value) in [
                ("artifact name", artifact.name.as_str()),
                ("artifact registry", artifact.registry.as_str()),
                ("artifact repository", artifact.repository.as_str()),
                ("artifact tag", artifact.tag.as_str()),
            ] {
                if !valid_token(value) {
                    return Err(DependencyLockError::EmptyField {
                        dependency: dependency.to_owned(),
                        field,
                    });
                }
            }
            if let Some(kind) = artifact.kind.as_deref()
                && !valid_token(kind)
            {
                return Err(DependencyLockError::EmptyField {
                    dependency: dependency.to_owned(),
                    field: "artifact kind",
                });
            }
            if !valid_sha256_digest(&artifact.digest) {
                return Err(DependencyLockError::InvalidDigest {
                    dependency: dependency.to_owned(),
                    artifact: artifact.name.clone(),
                    digest: artifact.digest.clone(),
                });
            }
            if !names.insert(artifact.name.as_str()) {
                return Err(DependencyLockError::DuplicateArtifact {
                    dependency: dependency.to_owned(),
                    artifact: artifact.name.clone(),
                });
            }
        }
        Ok(names)
    }

    fn validate_occurrences(
        &self,
        dependency: &str,
        artifact_names: &BTreeSet<&str>,
    ) -> Result<(), DependencyLockError> {
        let mut locations: HashSet<(&str, &OccurrenceLocator)> = HashSet::new();
        for occurrence in &self.occurrences {
            if !non_empty(&occurrence.file) {
                return Err(DependencyLockError::EmptyField {
                    dependency: dependency.to_owned(),
                    field: "occurrence file",
                });
            }
            if path::relative_path_problem(&occurrence.file).is_some() {
                return Err(DependencyLockError::InvalidOccurrenceFile {
                    dependency: dependency.to_owned(),
                    file: occurrence.file.clone(),
                });
            }
            if !catalog::valid_dotted_id(&occurrence.adapter) {
                return Err(DependencyLockError::InvalidAdapter {
                    dependency: dependency.to_owned(),
                    file: occurrence.file.clone(),
                    adapter: occurrence.adapter.clone(),
                });
            }
            if occurrence.adapter_version == 0 {
                return Err(DependencyLockError::InvalidAdapterVersion {
                    dependency: dependency.to_owned(),
                    file: occurrence.file.clone(),
                });
            }
            if let Some(artifact) = occurrence.artifact.as_deref() {
                if !valid_token(artifact) {
                    return Err(DependencyLockError::EmptyField {
                        dependency: dependency.to_owned(),
                        field: "occurrence artifact",
                    });
                }
                if !artifact_names.contains(artifact) {
                    return Err(DependencyLockError::UnknownArtifact {
                        dependency: dependency.to_owned(),
                        file: occurrence.file.clone(),
                        artifact: artifact.to_owned(),
                    });
                }
            }
            if occurrence
                .proof_basis
                .as_deref()
                .is_some_and(|basis| !non_empty(basis))
            {
                return Err(DependencyLockError::EmptyField {
                    dependency: dependency.to_owned(),
                    field: "occurrence proof_basis",
                });
            }
            if !locations.insert((occurrence.file.as_str(), &occurrence.locator)) {
                return Err(DependencyLockError::DuplicateOccurrence {
                    dependency: dependency.to_owned(),
                    file: occurrence.file.clone(),
                });
            }
            if let Some(reason) = occurrence.locator.problem() {
                return Err(DependencyLockError::InvalidLocator {
                    dependency: dependency.to_owned(),
                    file: occurrence.file.clone(),
                    reason,
                });
            }
            if let Some(reason) = occurrence.observed.problem() {
                return Err(DependencyLockError::InvalidObserved {
                    dependency: dependency.to_owned(),
                    file: occurrence.file.clone(),
                    reason,
                });
            }
            if let Some(reason) =
                representation_pin_problem(occurrence.representation, occurrence.pin)
            {
                return Err(DependencyLockError::InvalidRepresentationPin {
                    dependency: dependency.to_owned(),
                    file: occurrence.file.clone(),
                    reason,
                });
            }
            if let Some(reason) = observed_consistency_problem(
                occurrence.representation,
                occurrence.pin,
                &occurrence.observed,
            ) {
                return Err(DependencyLockError::InvalidObserved {
                    dependency: dependency.to_owned(),
                    file: occurrence.file.clone(),
                    reason,
                });
            }
        }
        Ok(())
    }

    fn validate_proofs(&self, dependency: &str) -> Result<(), DependencyLockError> {
        let proofs = self.proofs.iter().enumerate();
        for (index, proof) in proofs {
            if !non_empty(&proof.kind) {
                return Err(DependencyLockError::InvalidProof {
                    dependency: dependency.to_owned(),
                    index,
                    reason: "kind must not be empty",
                });
            }
            if !catalog::valid_dotted_id(&proof.kind) {
                return Err(DependencyLockError::InvalidProof {
                    dependency: dependency.to_owned(),
                    index,
                    reason: "kind must be a dotted lowercase kebab ID with at least two segments",
                });
            }
            if !non_empty(&proof.basis) {
                return Err(DependencyLockError::InvalidProof {
                    dependency: dependency.to_owned(),
                    index,
                    reason: "basis must not be empty",
                });
            }
            if proof
                .result
                .as_deref()
                .is_some_and(|result| !non_empty(result))
            {
                return Err(DependencyLockError::InvalidProof {
                    dependency: dependency.to_owned(),
                    index,
                    reason: "result must not be empty",
                });
            }
        }
        Ok(())
    }
}

fn non_empty(value: &str) -> bool {
    !value.trim().is_empty() && value.trim() == value && !value.chars().any(char::is_control)
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && !value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
}

fn valid_env_name(value: &str) -> bool {
    let mut characters = value.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

const fn representation_pin_problem(
    representation: Representation,
    pin: Option<PinPolicy>,
) -> Option<&'static str> {
    match (representation, pin) {
        (Representation::Version | Representation::Commit, None)
        | (Representation::Image, Some(_))
        | (Representation::Tag, Some(PinPolicy::Tag))
        | (Representation::Digest, Some(PinPolicy::Digest)) => None,
        (Representation::Version, Some(_)) => Some("representation version requires no pin policy"),
        (Representation::Commit, Some(_)) => Some("representation commit requires no pin policy"),
        (Representation::Image, None) => Some("representation image requires a pin policy"),
        (Representation::Tag, _) => Some("representation tag requires pin policy tag"),
        (Representation::Digest, _) => Some("representation digest requires pin policy digest"),
    }
}

fn observed_consistency_problem(
    representation: Representation,
    pin: Option<PinPolicy>,
    observed: &OccurrenceValue,
) -> Option<&'static str> {
    let has_version = observed.version.as_deref().is_some_and(non_empty);
    let has_tag = observed.tag.as_deref().is_some_and(non_empty);
    let has_digest = observed.digest.as_deref().is_some_and(non_empty);
    let has_raw = non_empty(&observed.raw);
    match (representation, pin) {
        (Representation::Version, _) => {
            (!has_version).then_some("representation version requires observed version")
        }
        (Representation::Image, Some(PinPolicy::Tag)) => {
            if !has_tag {
                Some("representation image with pin tag requires observed tag")
            } else if !has_raw {
                Some("representation image with pin tag requires observed raw")
            } else {
                None
            }
        }
        (Representation::Image, Some(PinPolicy::TagAndDigest)) => {
            if !has_tag {
                Some("representation image with pin tag-and-digest requires observed tag")
            } else if !has_digest {
                Some("representation image with pin tag-and-digest requires observed digest")
            } else {
                None
            }
        }
        (Representation::Image, Some(PinPolicy::Digest)) => {
            if !has_digest {
                Some("representation image with pin digest requires observed digest")
            } else if !has_raw {
                Some("representation image with pin digest requires observed raw")
            } else {
                None
            }
        }
        (Representation::Image, None) => None,
        (Representation::Tag, _) => {
            (!has_tag).then_some("representation tag requires observed tag")
        }
        (Representation::Digest, _) => {
            (!has_digest).then_some("representation digest requires observed digest")
        }
        (Representation::Commit, _) => {
            (!has_raw).then_some("representation commit requires observed raw")
        }
    }
}

fn valid_sha256_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn path_problem(path: &[String]) -> Option<&'static str> {
    if path.is_empty() {
        Some("mapping path must not be empty")
    } else if path.iter().any(String::is_empty) {
        Some("mapping path segments must not be empty")
    } else if path
        .iter()
        .any(|segment| segment.chars().any(char::is_control))
    {
        Some("mapping path segments must not contain control characters")
    } else {
        None
    }
}
