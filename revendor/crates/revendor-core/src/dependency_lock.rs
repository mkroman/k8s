//! Verified state for one live dependency.
//!
//! Unlike a vendored component lock, a dependency lock records every artifact
//! resolved for the dependency, every occurrence edited in repository files,
//! and the local proofs that validated the update. The lock is schema-versioned
//! independently from the component [`Lock`](crate::Lock).

// serde generates an empty helper enum while deriving `Deserialize` for the
// fieldless `ImageRefFile {}` struct variant in `OccurrenceLocator`.
#![allow(clippy::empty_enums)]

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::catalog::{valid_dependency_name, valid_dotted_id};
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
        let text = std::fs::read_to_string(path).map_err(|source| CoreError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let lock: Self = toml::from_str(&text).map_err(|source| CoreError::TomlRead {
            path: path.to_path_buf(),
            source,
        })?;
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
        if !valid_dependency_name(&self.name) {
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
            if !valid_dotted_id(&occurrence.adapter) {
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
        for (index, proof) in self.proofs.iter().enumerate() {
            if !non_empty(&proof.kind) {
                return Err(DependencyLockError::InvalidProof {
                    dependency: dependency.to_owned(),
                    index,
                    reason: "kind must not be empty",
                });
            }
            if !valid_dotted_id(&proof.kind) {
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

/// Errors raised while validating a dependency lock.
#[derive(Debug, Error)]
#[must_use]
pub enum DependencyLockError {
    /// The lock uses an unsupported schema version.
    #[error(
        "invalid dependency lock for {dependency}: unsupported format {format}, expected {expected}"
    )]
    Format {
        /// The dependency the lock belongs to.
        dependency: String,
        /// Format found in the lock.
        format: u32,
        /// Format this tool writes.
        expected: u32,
    },
    /// The lock belongs to a different dependency.
    #[error("invalid dependency lock for {dependency}: lock names dependency {name:?}")]
    WrongDependency {
        /// The dependency the lock was loaded for.
        dependency: String,
        /// The dependency named inside the lock.
        name: String,
    },
    /// The dependency name is not a valid ID.
    #[error(
        "invalid dependency lock for {dependency}: dependency name {name:?} must contain only ASCII letters, digits and hyphens"
    )]
    InvalidName {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The offending name.
        name: String,
    },
    /// A required string field is empty.
    #[error("invalid dependency lock for {dependency}: {field} must not be empty")]
    EmptyField {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The offending field name.
        field: &'static str,
    },
    /// The declaration recipe hash is not `sha256:<hex>`.
    #[error(
        "invalid dependency lock for {dependency}: recipe_hash {recipe_hash:?} is not sha256:<64 lowercase hex>"
    )]
    InvalidRecipeHash {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The offending recipe hash.
        recipe_hash: String,
    },
    /// An artifact digest is not `sha256:<hex>`.
    #[error(
        "invalid dependency lock for {dependency}: artifact {artifact:?} digest {digest:?} is not sha256:<64 lowercase hex>"
    )]
    InvalidDigest {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The offending artifact name.
        artifact: String,
        /// The offending digest.
        digest: String,
    },
    /// Two artifacts share the same lock-local name.
    #[error("invalid dependency lock for {dependency}: duplicate artifact {artifact:?}")]
    DuplicateArtifact {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The duplicated artifact name.
        artifact: String,
    },
    /// An occurrence refers to an artifact that is not in the lock.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} refers to unknown artifact {artifact:?}"
    )]
    UnknownArtifact {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
        /// The unknown artifact name.
        artifact: String,
    },
    /// An occurrence file path escapes the repository or is malformed.
    #[error(
        "invalid dependency lock for {dependency}: occurrence file {file:?} must be a normalized repository-relative path"
    )]
    InvalidOccurrenceFile {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The offending occurrence file.
        file: String,
    },
    /// An occurrence adapter ID is not dotted lowercase kebab segments.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} adapter {adapter:?} must be at least two dotted lowercase kebab segments (at most 96 characters, no leading, trailing, or double hyphens)"
    )]
    InvalidAdapter {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
        /// The offending adapter ID.
        adapter: String,
    },
    /// An occurrence records adapter version zero.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} adapter_version must be greater than zero"
    )]
    InvalidAdapterVersion {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
    },
    /// An occurrence representation and pin policy combination is invalid.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} has invalid representation or pin policy: {reason}"
    )]
    InvalidRepresentationPin {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
        /// Why the representation or pin policy is invalid.
        reason: &'static str,
    },
    /// An occurrence locator is malformed.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} has invalid locator: {reason}"
    )]
    InvalidLocator {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
        /// Why the locator is invalid.
        reason: &'static str,
    },
    /// Two occurrences share the same file and semantic location.
    #[error("invalid dependency lock for {dependency}: duplicate occurrence locator in {file}")]
    DuplicateOccurrence {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the duplicate occurrence.
        file: String,
    },
    /// An occurrence's observed value is malformed.
    #[error(
        "invalid dependency lock for {dependency}: occurrence in {file} has invalid observed value: {reason}"
    )]
    InvalidObserved {
        /// The dependency the lock belongs to.
        dependency: String,
        /// The file containing the occurrence.
        file: String,
        /// Why the observed value is invalid.
        reason: &'static str,
    },
    /// A recorded proof is malformed.
    #[error("invalid dependency lock for {dependency}: proof {index} is invalid: {reason}")]
    InvalidProof {
        /// The dependency the lock belongs to.
        dependency: String,
        /// Zero-based proof index.
        index: usize,
        /// Why the proof is invalid.
        reason: &'static str,
    },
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

#[cfg(test)]
mod tests {
    use super::{
        DEPENDENCY_LOCK_FORMAT, DependencyArtifactLock, DependencyLock, DependencyLockError,
        DependencyOccurrenceLock, DependencyProofLock, OccurrenceLocator, OccurrenceValue,
        PinPolicy, Representation, WorkflowEnvLayout, WorkflowScope,
    };

    fn digest(byte: &str) -> String {
        format!("sha256:{}", byte.repeat(64))
    }

    fn artifact() -> DependencyArtifactLock {
        DependencyArtifactLock {
            name: "app".to_owned(),
            registry: "ghcr.io".to_owned(),
            repository: "owner/app".to_owned(),
            tag: "v1.2.3".to_owned(),
            digest: digest("b"),
            kind: Some("oci-image".to_owned()),
        }
    }

    fn occurrence_with(
        file: &str,
        locator: OccurrenceLocator,
        representation: Representation,
        pin: Option<PinPolicy>,
        observed: OccurrenceValue,
    ) -> DependencyOccurrenceLock {
        DependencyOccurrenceLock {
            file: file.to_owned(),
            adapter: "helm.chart.app-version".to_owned(),
            adapter_version: 1,
            locator,
            representation,
            pin,
            artifact: Some("app".to_owned()),
            observed,
            proof_basis: Some("helm.render".to_owned()),
        }
    }

    fn occurrence(
        file: &str,
        locator: OccurrenceLocator,
        observed: OccurrenceValue,
    ) -> DependencyOccurrenceLock {
        occurrence_with(file, locator, Representation::Version, None, observed)
    }

    fn observed(raw: &str) -> OccurrenceValue {
        OccurrenceValue {
            raw: raw.to_owned(),
            version: Some("1.2.3".to_owned()),
            tag: Some("v1.2.3".to_owned()),
            digest: None,
        }
    }

    fn image_tag_digest_observed(raw: &str, tag: &str, digest: &str) -> OccurrenceValue {
        OccurrenceValue {
            raw: raw.to_owned(),
            version: None,
            tag: Some(tag.to_owned()),
            digest: Some(digest.to_owned()),
        }
    }

    fn image_digest_observed(raw: &str, digest: &str) -> OccurrenceValue {
        OccurrenceValue {
            raw: raw.to_owned(),
            version: None,
            tag: None,
            digest: Some(digest.to_owned()),
        }
    }

    fn split_observed(digest: &str) -> OccurrenceValue {
        OccurrenceValue {
            raw: String::new(),
            version: None,
            tag: Some("v1.2.3".to_owned()),
            digest: Some(digest.to_owned()),
        }
    }

    fn digest_observed(digest: &str) -> OccurrenceValue {
        OccurrenceValue {
            raw: String::new(),
            version: None,
            tag: None,
            digest: Some(digest.to_owned()),
        }
    }

    fn commit_observed(raw: &str) -> OccurrenceValue {
        OccurrenceValue {
            raw: raw.to_owned(),
            version: None,
            tag: None,
            digest: None,
        }
    }

    fn lock() -> DependencyLock {
        DependencyLock {
            format: DEPENDENCY_LOCK_FORMAT,
            tool_version: "0.2.7".to_owned(),
            name: "demo".to_owned(),
            recipe_hash: digest("a"),
            version: "1.2.3".to_owned(),
            tag: "v1.2.3".to_owned(),
            hold: false,
            source_ref: Some("github.release:42".to_owned()),
            artifacts: vec![artifact()],
            occurrences: vec![occurrence(
                "apps/demo/values.yaml",
                OccurrenceLocator::YamlScalar {
                    path: vec!["image".to_owned(), "tag".to_owned()],
                },
                observed("1.2.3"),
            )],
            proofs: vec![DependencyProofLock {
                kind: "helm.render".to_owned(),
                basis: "chart".to_owned(),
                result: Some("ok".to_owned()),
            }],
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn round_trips_all_locator_and_policy_variants() {
        let mut dependency_lock = lock();
        dependency_lock.occurrences = vec![
            occurrence(
                "a.yaml",
                OccurrenceLocator::YamlScalar {
                    path: vec!["image".to_owned(), "tag".to_owned()],
                },
                observed("1.2.3"),
            ),
            occurrence_with(
                "b.yaml",
                OccurrenceLocator::ArtifactHubImage {
                    path: vec!["annotations".to_owned(), "artifacthub.io/images".to_owned()],
                    entry: "app".to_owned(),
                },
                Representation::Image,
                Some(PinPolicy::TagAndDigest),
                image_tag_digest_observed("ghcr.io/owner/app:v1.2.3", "v1.2.3", &digest("b")),
            ),
            occurrence_with(
                "c.yaml",
                OccurrenceLocator::WorkflowEnv {
                    scope: WorkflowScope::Workflow {},
                    layout: WorkflowEnvLayout::Inline {
                        env: "IMAGE".to_owned(),
                    },
                },
                Representation::Image,
                Some(PinPolicy::Tag),
                observed("ghcr.io/owner/app:v1.2.3"),
            ),
            occurrence_with(
                "d.yaml",
                OccurrenceLocator::WorkflowEnv {
                    scope: WorkflowScope::Job {
                        job: "build".to_owned(),
                    },
                    layout: WorkflowEnvLayout::SplitImageDigest {
                        image_env: "IMAGE".to_owned(),
                        digest_env: "DIGEST".to_owned(),
                    },
                },
                Representation::Image,
                Some(PinPolicy::TagAndDigest),
                split_observed(&digest("c")),
            ),
            occurrence_with(
                "e.yaml",
                OccurrenceLocator::WorkflowEnv {
                    scope: WorkflowScope::Step {
                        job: "build".to_owned(),
                        step: "push".to_owned(),
                    },
                    layout: WorkflowEnvLayout::Inline {
                        env: "IMAGE".to_owned(),
                    },
                },
                Representation::Digest,
                Some(PinPolicy::Digest),
                digest_observed(&digest("d")),
            ),
            occurrence_with(
                "f.txt",
                OccurrenceLocator::ImageRefFile {},
                Representation::Image,
                Some(PinPolicy::Digest),
                image_digest_observed("ghcr.io/owner/app", &digest("c")),
            ),
            occurrence_with(
                "g.yaml",
                OccurrenceLocator::WorkflowEnv {
                    scope: WorkflowScope::Job {
                        job: "build".to_owned(),
                    },
                    layout: WorkflowEnvLayout::SplitRepositoryTagDigest {
                        repository_env: "REPOSITORY".to_owned(),
                        tag_env: "TAG".to_owned(),
                        digest_env: "DIGEST".to_owned(),
                    },
                },
                Representation::Image,
                Some(PinPolicy::TagAndDigest),
                split_observed(&digest("e")),
            ),
            occurrence_with(
                "h.yaml",
                OccurrenceLocator::YamlScalar {
                    path: vec!["image".to_owned(), "tag".to_owned()],
                },
                Representation::Tag,
                Some(PinPolicy::Tag),
                observed("v1.2.3"),
            ),
            occurrence_with(
                "i.yaml",
                OccurrenceLocator::YamlScalar {
                    path: vec!["image".to_owned(), "digest".to_owned()],
                },
                Representation::Digest,
                Some(PinPolicy::Digest),
                digest_observed(&digest("f")),
            ),
            occurrence_with(
                "j.yaml",
                OccurrenceLocator::YamlScalar {
                    path: vec!["commit".to_owned()],
                },
                Representation::Commit,
                None,
                commit_observed("0123456789abcdef"),
            ),
        ];
        dependency_lock
            .validate("demo")
            .expect("all locator and policy variants validate");
        let text = dependency_lock.to_toml().expect("serialises");
        let parsed: DependencyLock = toml::from_str(&text).expect("parses");
        assert_eq!(parsed, dependency_lock);
        assert_eq!(parsed.to_toml().expect("serialises"), text);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn parses_canonical_schema_names() {
        let text = format!(
            r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"

[[artifacts]]
name = "app"
registry = "ghcr.io"
repository = "owner/app"
tag = "v1.2.3"
digest = "{}"

[[occurrences]]
file = "a.yaml"
adapter = "helm.chart.app-version"
adapter_version = 1
representation = "version"
artifact = "app"

[occurrences.locator]
kind = "yaml-scalar"
path = ["image", "tag"]

[occurrences.observed]
raw = "1.2.3"
version = "1.2.3"
tag = "v1.2.3"

[[occurrences]]
file = "b.yaml"
adapter = "helm.chart.image"
adapter_version = 2
representation = "image"
pin = "tag-and-digest"

[occurrences.locator]
kind = "artifact-hub-image"
path = ["annotations", "artifacthub.io/images"]
entry = "app"

[occurrences.observed]
raw = "ghcr.io/owner/app:v1.2.3"
tag = "v1.2.3"
digest = "{}"

[[occurrences]]
file = "c.yaml"
adapter = "workflow.image-env.inline"
adapter_version = 1
representation = "image"
pin = "tag"

[occurrences.locator]
kind = "workflow-env"

[occurrences.locator.scope]
kind = "workflow"

[occurrences.locator.layout]
kind = "inline"
env = "IMAGE"

[occurrences.observed]
raw = "ghcr.io/owner/app:v1.2.3"
tag = "v1.2.3"

[[occurrences]]
file = "d.yaml"
adapter = "workflow.image-env.split"
adapter_version = 1
representation = "image"
pin = "digest"

[occurrences.locator]
kind = "workflow-env"

[occurrences.locator.scope]
kind = "job"
job = "build"

[occurrences.locator.layout]
kind = "split-image-digest"
image_env = "IMAGE"
digest_env = "DIGEST"

[occurrences.observed]
raw = "ghcr.io/owner/app:v1.2.3"
tag = "v1.2.3"
digest = "{}"

[[occurrences]]
file = "e.txt"
adapter = "workflow.image-ref"
adapter_version = 1
representation = "digest"
pin = "digest"

[occurrences.locator]
kind = "image-ref-file"

[occurrences.observed]
digest = "{}"

[[occurrences]]
file = "f.yaml"
adapter = "yaml.tag"
adapter_version = 1
representation = "tag"
pin = "tag"

[occurrences.locator]
kind = "workflow-env"

[occurrences.locator.scope]
kind = "step"
job = "build"
step = "push"

[occurrences.locator.layout]
kind = "split-repository-tag-digest"
repository_env = "REPOSITORY"
tag_env = "TAG"
digest_env = "DIGEST"

[occurrences.observed]
tag = "v1.2.3"
digest = "{}"

[[occurrences]]
file = "g.yaml"
adapter = "git.commit"
adapter_version = 1
representation = "commit"

[occurrences.locator]
kind = "yaml-scalar"
path = ["commit"]

[occurrences.observed]
raw = "0123456789abcdef"
"#,
            digest("a"),
            digest("b"),
            digest("c"),
            digest("d"),
            digest("e"),
            digest("f"),
        );
        let dependency_lock: DependencyLock = toml::from_str(&text).expect("canonical lock parses");
        dependency_lock
            .validate("demo")
            .expect("canonical lock validates");
        let serialized = dependency_lock.to_toml().expect("serialises");
        assert!(serialized.contains("representation = \"version\""));
        assert!(serialized.contains("pin = \"tag-and-digest\""));
        assert!(serialized.contains("kind = \"workflow-env\""));
        assert!(serialized.contains("kind = \"split-repository-tag-digest\""));
        assert!(serialized.contains("raw = \"1.2.3\""));
    }

    #[test]
    fn parses_minimal_lock_with_defaults() {
        let text = format!(
            r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"
"#,
            digest("a")
        );
        let dependency_lock: DependencyLock = toml::from_str(&text).expect("parses");
        assert!(!dependency_lock.hold);
        assert_eq!(dependency_lock.source_ref, None);
        assert_eq!(dependency_lock.artifacts, Vec::new());
        assert_eq!(dependency_lock.occurrences, Vec::new());
        assert_eq!(dependency_lock.proofs, Vec::new());
        dependency_lock
            .validate("demo")
            .expect("minimal lock validates");
    }

    #[test]
    fn rejects_bad_format_and_names() {
        let mut dependency_lock = lock();
        dependency_lock.format = 2;
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::Format { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.name = "other".to_owned();
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::WrongDependency { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.name = "Bad_Name".to_owned();
        assert!(matches!(
            dependency_lock.validate("Bad_Name"),
            Err(DependencyLockError::InvalidName { .. })
        ));
    }

    #[test]
    fn rejects_unresolved_artifact_references() {
        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].artifact = Some("missing".to_owned());
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::UnknownArtifact { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].artifact = None;
        dependency_lock
            .validate("demo")
            .expect("occurrence without artifact validates");
    }

    #[test]
    fn round_trips_hold_flag() {
        let mut dependency_lock = lock();
        dependency_lock.hold = true;
        let text = dependency_lock.to_toml().expect("serialises");
        let parsed: DependencyLock = toml::from_str(&text).expect("parses");
        assert!(parsed.hold);
        assert_eq!(parsed, dependency_lock);
    }

    #[test]
    fn rejects_invalid_hashes_and_digests() {
        let mut dependency_lock = lock();
        dependency_lock.recipe_hash = "sha256:xyz".to_owned();
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidRecipeHash { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.recipe_hash = format!("sha256:{}", "A".repeat(64));
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidRecipeHash { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.artifacts[0].digest = "sha256:1234".to_owned();
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidDigest { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.artifacts[0].digest = format!("sha256:{}", "F".repeat(64));
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidDigest { .. })
        ));
    }

    #[test]
    fn rejects_invalid_artifacts() {
        let mut dependency_lock = lock();
        dependency_lock.artifacts.push(artifact());
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::DuplicateArtifact { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.artifacts[0].registry = String::new();
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::EmptyField { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.artifacts[0].kind = Some(String::new());
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::EmptyField { .. })
        ));

        for (field, value) in [
            ("name", " app"),
            ("registry", "ghcr.io "),
            ("repository", "owner/\tapp"),
            ("tag", "v1.2.3\n"),
            ("kind", " oci-image"),
        ] {
            let mut dependency_lock = lock();
            match field {
                "name" => dependency_lock.artifacts[0].name = value.to_owned(),
                "registry" => dependency_lock.artifacts[0].registry = value.to_owned(),
                "repository" => dependency_lock.artifacts[0].repository = value.to_owned(),
                "tag" => dependency_lock.artifacts[0].tag = value.to_owned(),
                "kind" => dependency_lock.artifacts[0].kind = Some(value.to_owned()),
                _ => unreachable!(),
            }
            assert!(
                matches!(
                    dependency_lock.validate("demo"),
                    Err(DependencyLockError::EmptyField { .. })
                ),
                "artifact field {field} value {value:?} must be rejected"
            );
        }
    }

    #[test]
    fn validates_adapter_grammar_and_version() {
        for adapter in [
            "helm.chart.app-version",
            "a.b",
            "workflow.image-env.inline",
            "github-release.tags",
            "github.release",
            "github-actions.workflow.image-env",
            "artifact.hub-image",
            "9helm.9chart",
        ] {
            let mut dependency_lock = lock();
            dependency_lock.occurrences[0].adapter = adapter.to_owned();
            dependency_lock
                .validate("demo")
                .unwrap_or_else(|error| panic!("adapter {adapter:?} must validate: {error}"));
        }

        for adapter in [
            "",
            "helm",
            "helm.",
            ".helm",
            "helm..chart",
            "Helm.chart",
            "Helm.x",
            "helm.Chart",
            "helm.chart-",
            "helm.ch--art",
            "helm-.chart",
            "-helm.chart",
            "helm.-chart",
            "helm.chart.name_more",
            "helm/chart",
            "helm chart",
            "helm.chart.",
            "helm.chart\n",
        ] {
            let mut dependency_lock = lock();
            dependency_lock.occurrences[0].adapter = adapter.to_owned();
            assert!(
                matches!(
                    dependency_lock.validate("demo"),
                    Err(DependencyLockError::InvalidAdapter { .. })
                ),
                "adapter {adapter:?} must be rejected"
            );
        }

        let mut dependency_lock = lock();
        let too_long = format!("helm.{}", "a".repeat(92));
        assert_eq!(too_long.len(), 97);
        dependency_lock.occurrences[0].adapter = too_long;
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidAdapter { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].adapter_version = 0;
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidAdapterVersion { .. })
        ));
    }

    #[test]
    fn enforces_representation_pin_matrix() {
        let pins = [
            None,
            Some(PinPolicy::Tag),
            Some(PinPolicy::TagAndDigest),
            Some(PinPolicy::Digest),
        ];
        for representation in [
            Representation::Version,
            Representation::Image,
            Representation::Tag,
            Representation::Digest,
            Representation::Commit,
        ] {
            for pin in pins {
                let expected_valid = matches!(
                    (representation, pin),
                    (Representation::Version | Representation::Commit, None)
                        | (Representation::Image, Some(_))
                        | (Representation::Tag, Some(PinPolicy::Tag))
                        | (Representation::Digest, Some(PinPolicy::Digest))
                );
                let mut dependency_lock = lock();
                dependency_lock.occurrences[0].representation = representation;
                dependency_lock.occurrences[0].pin = pin;
                dependency_lock.occurrences[0].observed = match (representation, pin) {
                    (Representation::Version, _) => OccurrenceValue {
                        raw: "1.2.3".to_owned(),
                        version: Some("1.2.3".to_owned()),
                        tag: None,
                        digest: None,
                    },
                    (Representation::Image, Some(PinPolicy::Tag)) => OccurrenceValue {
                        raw: "ghcr.io/owner/app:v1.2.3".to_owned(),
                        version: None,
                        tag: Some("v1.2.3".to_owned()),
                        digest: None,
                    },
                    (Representation::Image, Some(PinPolicy::TagAndDigest)) => {
                        image_tag_digest_observed(
                            "ghcr.io/owner/app:v1.2.3",
                            "v1.2.3",
                            &digest("b"),
                        )
                    }
                    (Representation::Image, Some(PinPolicy::Digest)) => {
                        image_digest_observed("ghcr.io/owner/app", &digest("b"))
                    }
                    (Representation::Tag, _) => OccurrenceValue {
                        raw: "v1.2.3".to_owned(),
                        version: None,
                        tag: Some("v1.2.3".to_owned()),
                        digest: None,
                    },
                    (Representation::Digest, _) => digest_observed(&digest("b")),
                    (Representation::Commit, _) => commit_observed("0123456789abcdef"),
                    (Representation::Image, None) => observed("ghcr.io/owner/app:v1.2.3"),
                };
                let result = dependency_lock.validate("demo");
                if expected_valid {
                    result.unwrap_or_else(|error| {
                        panic!(
                            "representation {representation:?} with pin {pin:?} must validate: {error}"
                        )
                    });
                } else {
                    assert!(
                        matches!(
                            result,
                            Err(DependencyLockError::InvalidRepresentationPin { .. })
                        ),
                        "representation {representation:?} with pin {pin:?} must be rejected"
                    );
                }
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn rejects_invalid_locators_and_workflow_layouts() {
        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].locator = OccurrenceLocator::YamlScalar {
            path: vec!["image".to_owned(), String::new()],
        };
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidLocator { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].locator = OccurrenceLocator::YamlScalar {
            path: vec!["image".to_owned(), "tag\u{0007}".to_owned()],
        };
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidLocator { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].locator = OccurrenceLocator::WorkflowEnv {
            scope: WorkflowScope::Step {
                job: "build".to_owned(),
                step: String::new(),
            },
            layout: WorkflowEnvLayout::Inline {
                env: "IMAGE".to_owned(),
            },
        };
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidLocator { .. })
        ));

        for layout in [
            WorkflowEnvLayout::Inline { env: String::new() },
            WorkflowEnvLayout::Inline {
                env: " IMAGE".to_owned(),
            },
            WorkflowEnvLayout::Inline {
                env: "IMAGE\u{0007}".to_owned(),
            },
            WorkflowEnvLayout::Inline {
                env: "A B".to_owned(),
            },
            WorkflowEnvLayout::Inline {
                env: "1A".to_owned(),
            },
            WorkflowEnvLayout::Inline {
                env: "A=B".to_owned(),
            },
            WorkflowEnvLayout::Inline {
                env: "A$B".to_owned(),
            },
            WorkflowEnvLayout::SplitImageDigest {
                image_env: String::new(),
                digest_env: "DIGEST".to_owned(),
            },
            WorkflowEnvLayout::SplitImageDigest {
                image_env: "1A".to_owned(),
                digest_env: "DIGEST".to_owned(),
            },
            WorkflowEnvLayout::SplitImageDigest {
                image_env: "A B".to_owned(),
                digest_env: "DIGEST".to_owned(),
            },
            WorkflowEnvLayout::SplitImageDigest {
                image_env: "A=B".to_owned(),
                digest_env: "DIGEST".to_owned(),
            },
            WorkflowEnvLayout::SplitImageDigest {
                image_env: "A$B".to_owned(),
                digest_env: "DIGEST".to_owned(),
            },
            WorkflowEnvLayout::SplitImageDigest {
                image_env: "IMAGE".to_owned(),
                digest_env: String::new(),
            },
            WorkflowEnvLayout::SplitImageDigest {
                image_env: "IMAGE".to_owned(),
                digest_env: "IMAGE".to_owned(),
            },
            WorkflowEnvLayout::SplitImageDigest {
                image_env: "IMAGE".to_owned(),
                digest_env: "DIGEST\u{0007}".to_owned(),
            },
            WorkflowEnvLayout::SplitRepositoryTagDigest {
                repository_env: String::new(),
                tag_env: "TAG".to_owned(),
                digest_env: "DIGEST".to_owned(),
            },
            WorkflowEnvLayout::SplitRepositoryTagDigest {
                repository_env: "1REPOSITORY".to_owned(),
                tag_env: "TAG".to_owned(),
                digest_env: "DIGEST".to_owned(),
            },
            WorkflowEnvLayout::SplitRepositoryTagDigest {
                repository_env: "REPOSITORY".to_owned(),
                tag_env: String::new(),
                digest_env: "DIGEST".to_owned(),
            },
            WorkflowEnvLayout::SplitRepositoryTagDigest {
                repository_env: "REPOSITORY".to_owned(),
                tag_env: "A=B".to_owned(),
                digest_env: "DIGEST".to_owned(),
            },
            WorkflowEnvLayout::SplitRepositoryTagDigest {
                repository_env: "REPOSITORY".to_owned(),
                tag_env: "TAG".to_owned(),
                digest_env: "A$B".to_owned(),
            },
            WorkflowEnvLayout::SplitRepositoryTagDigest {
                repository_env: "REPOSITORY".to_owned(),
                tag_env: "TAG".to_owned(),
                digest_env: String::new(),
            },
            WorkflowEnvLayout::SplitRepositoryTagDigest {
                repository_env: "REPOSITORY".to_owned(),
                tag_env: "TAG".to_owned(),
                digest_env: "TAG".to_owned(),
            },
            WorkflowEnvLayout::SplitRepositoryTagDigest {
                repository_env: "DIGEST".to_owned(),
                tag_env: "TAG".to_owned(),
                digest_env: "DIGEST".to_owned(),
            },
            WorkflowEnvLayout::SplitRepositoryTagDigest {
                repository_env: "REPOSITORY".to_owned(),
                tag_env: "TAG".to_owned(),
                digest_env: "DIGEST\u{0007}".to_owned(),
            },
        ] {
            let mut dependency_lock = lock();
            dependency_lock.occurrences[0].locator = OccurrenceLocator::WorkflowEnv {
                scope: WorkflowScope::Job {
                    job: "build".to_owned(),
                },
                layout,
            };
            assert!(matches!(
                dependency_lock.validate("demo"),
                Err(DependencyLockError::InvalidLocator { .. })
            ));
        }
    }

    #[test]
    fn rejects_invalid_occurrences_and_observed_values() {
        let mut dependency_lock = lock();
        dependency_lock
            .occurrences
            .push(dependency_lock.occurrences[0].clone());
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::DuplicateOccurrence { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].observed = OccurrenceValue {
            raw: String::new(),
            version: None,
            tag: None,
            digest: None,
        };
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidObserved { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].observed.raw = "value\u{0007}".to_owned();
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidObserved { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].observed.tag = Some(String::new());
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidObserved { .. })
        ));
    }

    #[test]
    fn rejects_unsafe_occurrence_files_and_fields() {
        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].file = String::new();
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::EmptyField { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].file = "apps/demo/values\u{0007}.yaml".to_owned();
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::EmptyField { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].file = "../escape.yaml".to_owned();
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidOccurrenceFile { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].proof_basis = Some(String::new());
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::EmptyField { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].artifact = Some(" app".to_owned());
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::EmptyField { .. })
        ));
    }

    #[test]
    fn rejects_non_normalized_occurrence_files_and_duplicate_bypass() {
        for file in [
            "./apps/demo/values.yaml",
            "apps//demo/values.yaml",
            "apps/demo/",
            "apps/./demo/values.yaml",
            "apps/../demo/values.yaml",
            "apps\\demo\\values.yaml",
            "/apps/demo/values.yaml",
        ] {
            let mut dependency_lock = lock();
            dependency_lock.occurrences[0].file = file.to_owned();
            assert!(
                matches!(
                    dependency_lock.validate("demo"),
                    Err(DependencyLockError::InvalidOccurrenceFile { .. })
                ),
                "occurrence file {file:?} must be rejected"
            );
        }

        let mut dependency_lock = lock();
        let mut normalized_duplicate = dependency_lock.occurrences[0].clone();
        normalized_duplicate.file = "./apps/demo/values.yaml".to_owned();
        dependency_lock.occurrences.push(normalized_duplicate);
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidOccurrenceFile { .. })
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn rejects_observed_facets_missing_for_representation_and_pin() {
        let cases = [
            (
                Representation::Version,
                None,
                OccurrenceValue {
                    raw: "1.2.3".to_owned(),
                    version: None,
                    tag: Some("v1.2.3".to_owned()),
                    digest: None,
                },
            ),
            (
                Representation::Version,
                None,
                OccurrenceValue {
                    raw: "1.2.3".to_owned(),
                    version: Some(String::new()),
                    tag: None,
                    digest: None,
                },
            ),
            (
                Representation::Image,
                Some(PinPolicy::Tag),
                OccurrenceValue {
                    raw: "ghcr.io/owner/app".to_owned(),
                    version: None,
                    tag: None,
                    digest: None,
                },
            ),
            (
                Representation::Image,
                Some(PinPolicy::Tag),
                OccurrenceValue {
                    raw: String::new(),
                    version: None,
                    tag: Some("v1.2.3".to_owned()),
                    digest: None,
                },
            ),
            (
                Representation::Image,
                Some(PinPolicy::TagAndDigest),
                image_digest_observed("ghcr.io/owner/app", &digest("b")),
            ),
            (
                Representation::Image,
                Some(PinPolicy::TagAndDigest),
                OccurrenceValue {
                    raw: "ghcr.io/owner/app:v1.2.3".to_owned(),
                    version: None,
                    tag: Some("v1.2.3".to_owned()),
                    digest: None,
                },
            ),
            (
                Representation::Image,
                Some(PinPolicy::Digest),
                OccurrenceValue {
                    raw: "ghcr.io/owner/app".to_owned(),
                    version: None,
                    tag: None,
                    digest: None,
                },
            ),
            (
                Representation::Image,
                Some(PinPolicy::Digest),
                OccurrenceValue {
                    raw: String::new(),
                    version: None,
                    tag: None,
                    digest: Some(digest("b")),
                },
            ),
            (
                Representation::Tag,
                Some(PinPolicy::Tag),
                OccurrenceValue {
                    raw: "v1.2.3".to_owned(),
                    version: Some("1.2.3".to_owned()),
                    tag: None,
                    digest: None,
                },
            ),
            (
                Representation::Digest,
                Some(PinPolicy::Digest),
                OccurrenceValue {
                    raw: "sha256:0000".to_owned(),
                    version: None,
                    tag: Some("v1.2.3".to_owned()),
                    digest: None,
                },
            ),
            (
                Representation::Commit,
                None,
                OccurrenceValue {
                    raw: String::new(),
                    version: Some("1.2.3".to_owned()),
                    tag: None,
                    digest: None,
                },
            ),
        ];
        for (representation, pin, observed_value) in cases {
            let mut dependency_lock = lock();
            dependency_lock.occurrences[0].representation = representation;
            dependency_lock.occurrences[0].pin = pin;
            dependency_lock.occurrences[0].observed = observed_value;
            assert!(
                matches!(
                    dependency_lock.validate("demo"),
                    Err(DependencyLockError::InvalidObserved { .. })
                ),
                "missing observed facet for {representation:?} with pin {pin:?} must be rejected"
            );
        }
    }

    #[test]
    fn accepts_valid_env_names_and_shell_identifiers() {
        for env in ["IMAGE", "_IMAGE", "image_2", "A1_B2"] {
            let mut dependency_lock = lock();
            dependency_lock.occurrences[0].locator = OccurrenceLocator::WorkflowEnv {
                scope: WorkflowScope::Workflow {},
                layout: WorkflowEnvLayout::Inline {
                    env: env.to_owned(),
                },
            };
            dependency_lock
                .validate("demo")
                .unwrap_or_else(|error| panic!("env {env:?} must validate: {error}"));
        }
    }

    #[test]
    fn rejects_malformed_observed_digests() {
        for digest_value in [
            "sha256:xyz".to_owned(),
            "sha256:1234".to_owned(),
            format!("sha256:{}", "A".repeat(64)),
            "md5:00000000000000000000000000000000".to_owned(),
        ] {
            let mut dependency_lock = lock();
            dependency_lock.occurrences[0].observed.digest = Some(digest_value.clone());
            assert!(
                matches!(
                    dependency_lock.validate("demo"),
                    Err(DependencyLockError::InvalidObserved { .. })
                ),
                "observed digest {digest_value:?} must be rejected"
            );
        }

        let mut dependency_lock = lock();
        dependency_lock.occurrences[0].observed.digest = Some(digest("c"));
        dependency_lock
            .validate("demo")
            .expect("valid observed digest validates");
    }

    #[test]
    fn rejects_unknown_and_legacy_fields_on_lock_types() {
        let minimal = format!(
            r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"
unexpected = true
"#,
            digest("a")
        );
        assert!(toml::from_str::<DependencyLock>(&minimal).is_err());

        let artifact = format!(
            r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"

[[artifacts]]
name = "app"
registry = "ghcr.io"
repository = "owner/app"
tag = "v1.2.3"
digest = "{}"
unexpected = true
"#,
            digest("a"),
            digest("b")
        );
        assert!(toml::from_str::<DependencyLock>(&artifact).is_err());

        let occurrence_template = |extra: &str| {
            format!(
                r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"

[[occurrences]]
file = "apps/demo/values.yaml"
{extra}adapter = "workflow.image-ref"
adapter_version = 1
representation = "image"
pin = "digest"

[occurrences.locator]
kind = "image-ref-file"

[occurrences.observed]
raw = "ghcr.io/owner/app:v1.2.3"
digest = "{}"
"#,
                digest("a"),
                digest("c")
            )
        };
        let occurrence = occurrence_template("");
        assert!(
            toml::from_str::<DependencyLock>(&occurrence)
                .expect("canonical occurrence parses")
                .validate("demo")
                .is_ok()
        );
        assert!(
            toml::from_str::<DependencyLock>(&occurrence_template("unexpected = true\n")).is_err()
        );
        for legacy in [
            "manager = \"helm-values\"\n",
            "manager_version = 1\n",
            "codec = \"yaml-scalar\"\n",
            "dependency = \"demo\"\n",
        ] {
            assert!(
                toml::from_str::<DependencyLock>(&occurrence_template(legacy)).is_err(),
                "legacy occurrence field {legacy:?} must be rejected"
            );
        }
        let legacy_observed = occurrence.replace("raw =", "value =");
        assert!(toml::from_str::<DependencyLock>(&legacy_observed).is_err());
        let legacy_locator = occurrence.replace("kind = \"image-ref-file\"", "kind = \"yaml\"");
        assert!(toml::from_str::<DependencyLock>(&legacy_locator).is_err());
    }

    #[test]
    fn rejects_invalid_proofs() {
        for kind in [
            "",
            "helm",
            "helm.",
            ".helm",
            "helm..render",
            "Helm.render",
            "helm.render-",
            "helm.render_more",
            "helm.render extra",
            "helm--render.chart",
            "helm-.render",
        ] {
            let mut dependency_lock = lock();
            dependency_lock.proofs[0].kind = kind.to_owned();
            assert!(
                matches!(
                    dependency_lock.validate("demo"),
                    Err(DependencyLockError::InvalidProof { .. })
                ),
                "proof kind {kind:?} must be rejected"
            );
        }

        let mut dependency_lock = lock();
        dependency_lock.proofs[0].kind = "kustomize.build.render".to_owned();
        dependency_lock
            .validate("demo")
            .expect("dotted proof kind validates");
        let serialized = dependency_lock.to_toml().expect("serialises");
        assert!(serialized.contains("kind = \"kustomize.build.render\""));

        let mut dependency_lock = lock();
        dependency_lock.proofs[0].basis = " ".to_owned();
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidProof { .. })
        ));

        let mut dependency_lock = lock();
        dependency_lock.proofs[0].result = Some(String::new());
        assert!(matches!(
            dependency_lock.validate("demo"),
            Err(DependencyLockError::InvalidProof { .. })
        ));
    }

    #[test]
    fn rejects_unknown_fields_on_nested_lock_types() {
        let lock_text = |locator: &str| {
            format!(
                r#"format = {DEPENDENCY_LOCK_FORMAT}
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{}"
version = "1.2.3"
tag = "v1.2.3"

[[occurrences]]
file = "a.yaml"
adapter = "workflow.image-env.inline"
adapter_version = 1
representation = "image"
pin = "tag"

[occurrences.locator]
{locator}

[occurrences.observed]
raw = "ghcr.io/owner/app:v1.2.3"
tag = "v1.2.3"
"#,
                digest("a")
            )
        };
        let valid_locator = r#"kind = "workflow-env"

[occurrences.locator.scope]
kind = "workflow"

[occurrences.locator.layout]
kind = "inline"
env = "IMAGE""#;
        toml::from_str::<DependencyLock>(&lock_text(valid_locator))
            .expect("valid nested lock parses")
            .validate("demo")
            .expect("valid nested lock validates");

        for invalid_locator in [
            r#"kind = "workflow-env"
extra = true

[occurrences.locator.scope]
kind = "workflow"

[occurrences.locator.layout]
kind = "inline"
env = "IMAGE""#,
            r#"kind = "workflow-env"

[occurrences.locator.scope]
kind = "job"
job = "build"
extra = true

[occurrences.locator.layout]
kind = "inline"
env = "IMAGE""#,
            r#"kind = "workflow-env"

[occurrences.locator.scope]
kind = "workflow"

[occurrences.locator.layout]
kind = "inline"
env = "IMAGE"
extra = true"#,
        ] {
            assert!(
                toml::from_str::<DependencyLock>(&lock_text(invalid_locator)).is_err(),
                "nested unknown field must be rejected: {invalid_locator}"
            );
        }

        assert!(
            toml::from_str::<WorkflowScope>("kind = \"workflow\"\nextra = true\n").is_err(),
            "workflow scope must reject unknown fields"
        );
        assert!(
            toml::from_str::<WorkflowEnvLayout>(
                "kind = \"inline\"\nenv = \"IMAGE\"\nextra = true\n"
            )
            .is_err(),
            "workflow layout must reject unknown fields"
        );
        assert!(
            toml::from_str::<OccurrenceLocator>("kind = \"image-ref-file\"\nextra = true\n")
                .is_err(),
            "locator must reject unknown fields"
        );
    }

    #[test]
    fn serializes_workflow_scope_struct_variant() {
        let scope = WorkflowScope::Workflow {};
        let text = toml::to_string(&scope).expect("serialises");
        assert!(text.contains("kind = \"workflow\""), "{text}");
        let parsed: WorkflowScope = toml::from_str(&text).expect("parses");
        assert_eq!(parsed, scope);
    }

    #[test]
    fn serializes_dotted_proof_kind() {
        let dependency_lock = lock();
        let text = dependency_lock.to_toml().expect("serialises");
        assert!(text.contains("kind = \"helm.render\""), "{text}");
        let parsed: DependencyLock = toml::from_str(&text).expect("parses");
        assert_eq!(parsed, dependency_lock);
    }

    #[test]
    fn builds_lock_paths_and_loads_files() {
        assert_eq!(
            DependencyLock::path_for("revendor/locks", "demo"),
            "revendor/locks/demo.toml"
        );
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("demo.toml");
        let dependency_lock = lock();
        std::fs::write(&path, dependency_lock.to_toml().expect("serialises")).expect("writes lock");
        let loaded = DependencyLock::load(&path, "demo").expect("loads lock");
        assert_eq!(loaded, dependency_lock);
        assert!(DependencyLock::load(&path, "other").is_err());
    }
}
