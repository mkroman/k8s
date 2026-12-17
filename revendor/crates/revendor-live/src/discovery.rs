//! Typed repository discovery for live dependency managers and declarations.
//!
//! [`discover`] walks a repository deterministically, runs every enabled
//! manager and catalog declaration, and aggregates observations into typed
//! [`DiscoveredDependency`] values. Discovery never edits files.
//!
//! Manager IDs are the first dotted segment of an adapter ID: `helm` owns the
//! `helm.chart.app-version`, `helm.chart.artifacthub-image`, and
//! `helm.values.*` adapters; `github-actions` owns
//! `github-actions.workflow.image-env`. Dependency IDs for declarations use
//! their explicit `dependency` name or a lowercase slug of the GitHub
//! repository; auto-discovered images use a lowercase slug of their canonical
//! OCI repository such as `ghcr-io-owner-app`. Occurrences with the same
//! canonical source identity aggregate, while two different identities that
//! derive the same ID fail with [`DiscoveryError::DependencyIdCollision`].

mod declarations;
mod helm;
mod observed;
mod tree;
mod workflow;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use revendor_core::{
    Catalog, Declaration, DependencyBump, DependencySource, OccurrenceLocator, OccurrenceValue,
    PinPolicy, ProofConfig, Representation, WorkflowEnvLayout, WorkflowScope,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use walkdir::WalkDir;

use crate::oci::OciReference;
use crate::yaml::YamlPath;

/// Result of scanning a repository for live dependency candidates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Discovery {
    /// Discovered dependencies, sorted by stable dependency ID.
    #[serde(default)]
    pub dependencies: Vec<DiscoveredDependency>,
}

/// One discovered live dependency and all of its occurrences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveredDependency {
    /// Stable dependency ID used as a lock name and in groups.
    pub name: String,
    /// Optional human-readable description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Where newer versions of this dependency come from.
    pub source: DependencySourceSpec,
    /// Per-declaration maximum bump override, when configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bump: Option<DependencyBump>,
    /// Per-declaration minimum release age override, when configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_age: Option<String>,
    /// Per-declaration readiness delay override, when configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_after: Option<String>,
    /// Image repositories rendered alongside this dependency by declarations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires_images: Vec<String>,
    /// Local proofs configured by declarations for this dependency.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proofs: Vec<ProofConfig>,
    /// Catalog declarations that contributed to this dependency.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declarations: Vec<DiscoveredDeclaration>,
    /// All occurrences that update with this dependency, sorted
    /// deterministically by file, semantic locator, adapter, and raw value.
    pub occurrences: Vec<DiscoveredOccurrence>,
}

/// Version source for a discovered dependency.
///
/// JSON uses an internal `kind` tag with dotted/kebab names matching the core
/// catalog conventions:
///
/// - `github.release` and `github.tags` mirror [`DependencySource`] variants;
/// - `oci.image` names the canonical `registry/repository` whose OCI tags are
///   the update source for auto-discovered image occurrences;
/// - `declaration` preserves the exact [`DependencySource`] from a catalog
///   declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum DependencySourceSpec {
    /// Versions come from GitHub releases in `repository`.
    #[serde(rename = "github.release")]
    GitHubRelease {
        /// Repository in `owner/name` form.
        repository: String,
        /// Tag template containing one `{version}` placeholder.
        tag: String,
    },
    /// Versions come from GitHub tags in `repository`.
    #[serde(rename = "github.tags")]
    GitHubTags {
        /// Repository in `owner/name` form.
        repository: String,
        /// Tag template containing one `{version}` placeholder.
        tag: String,
    },
    /// Versions come from OCI tags in a canonical image repository.
    #[serde(rename = "oci.image")]
    OciImage {
        /// Canonical repository such as `ghcr.io/owner/app`.
        repository: String,
    },
    /// A source carried verbatim from a catalog declaration.
    #[serde(rename = "declaration")]
    Declaration {
        /// The declaration's core version source.
        source: DependencySource,
    },
}

impl DependencySourceSpec {
    /// Returns the repository locator for this source.
    #[must_use]
    pub fn repository(&self) -> &str {
        match self {
            Self::GitHubRelease { repository, .. }
            | Self::GitHubTags { repository, .. }
            | Self::OciImage { repository } => repository,
            Self::Declaration { source } => source.repository(),
        }
    }
}

/// Catalog declaration metadata that contributed to a dependency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveredDeclaration {
    /// Zero-based index in `Catalog::declarations`.
    pub index: usize,
    /// Repository-relative file of the declaration.
    pub file: String,
    /// YAML mapping path of the declaration scalar.
    pub path: Vec<String>,
}

/// One discovered occurrence of a dependency in a repository file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveredOccurrence {
    /// Repository-relative file containing the occurrence.
    pub file: String,
    /// Dotted canonical adapter ID, for example `helm.chart.app-version`.
    pub adapter: String,
    /// Adapter schema version; always greater than zero.
    pub adapter_version: u32,
    /// Semantic location within the file.
    pub locator: OccurrenceLocator,
    /// How the occurrence represents the dependency value.
    pub representation: Representation,
    /// How the occurrence pins an image, tag, or digest value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<PinPolicy>,
    /// Optional lock-local artifact name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    /// Value observed at the location.
    pub observed: OccurrenceValue,
}

/// Failure while walking or inspecting a repository for live dependencies.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[must_use]
pub enum DiscoveryError {
    /// A filesystem entry could not be walked.
    #[error("discovery: {path}: {message}")]
    File {
        /// Repository-relative path or scanned directory.
        path: String,
        /// Underlying failure description.
        message: String,
    },
    /// A declaration, YAML file, or manager candidate failed validation.
    #[error("{file}: {locator}: {message}")]
    Diagnostic {
        /// Repository-relative file.
        file: String,
        /// YAML path or structural locator.
        locator: String,
        /// Why the value was rejected.
        message: String,
    },
    /// Two different dependency identities derived the same dependency ID.
    #[error("discovery: dependency ID {name:?} collides between {first} and {second}")]
    DependencyIdCollision {
        /// Colliding dependency ID.
        name: String,
        /// First identity that claimed the ID.
        first: String,
        /// Second identity that derived the same ID.
        second: String,
    },
    /// Two occurrences claim the same semantic file locator.
    #[error("{file}: duplicate occurrence locator {locator}: {detail}")]
    LocatorConflict {
        /// Repository-relative file.
        file: String,
        /// Semantic locator label.
        locator: String,
        /// Detail describing the conflicting candidate.
        detail: String,
    },
}

impl DiscoveryError {
    pub(super) fn diagnostic(
        file: impl Into<String>,
        locator: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::Diagnostic {
            file: file.into(),
            locator: locator.into(),
            message: message.into(),
        }
    }
}

/// Scans `root` using the managers and declarations selected by `catalog`.
///
/// Files are visited in sorted repository-relative path order. `.git`, the
/// top-level `revendor` directory, configured lock directories, symlinks, and
/// non-UTF-8 paths are skipped. Manager and declaration paths are gated by
/// [`revendor_core::Managers`] enable patterns and `exclude_paths`.
///
/// # Errors
///
/// Returns [`DiscoveryError`] for directory walk failures, unreadable or
/// malformed candidate files, declaration path/shape diagnostics, dependency
/// ID collisions, and conflicting duplicate semantic occurrence locators.
pub fn discover(root: &Path, catalog: &Catalog) -> Result<Discovery, DiscoveryError> {
    let files = walk_repository(root, catalog)?;
    let mut collector = Collector::default();
    if catalog.managers.is_enabled("helm") {
        helm::discover(root, catalog, &files, &mut collector)?;
    }
    if catalog.managers.is_enabled("github-actions") {
        workflow::discover(root, catalog, &files, &mut collector)?;
    }
    declarations::discover(root, catalog, &files, &mut collector)?;
    Ok(collector.finish())
}

fn skipped_directories(catalog: &Catalog) -> BTreeSet<String> {
    let mut skipped = BTreeSet::new();
    skipped.insert("revendor".to_owned());
    for directory in [
        catalog.settings.lock_dir.as_str(),
        catalog.settings.dependency_lock_dir.as_str(),
    ] {
        let trimmed = directory.trim_end_matches('/');
        if !trimmed.is_empty() && trimmed != "." {
            skipped.insert(trimmed.to_owned());
        }
    }
    skipped
}

fn walk_repository(root: &Path, catalog: &Catalog) -> Result<Vec<String>, DiscoveryError> {
    let skipped = skipped_directories(catalog);
    let mut files = Vec::new();
    walk_directory(root, &skipped, &mut files)?;
    files.sort();
    Ok(files)
}

fn walk_directory(
    root: &Path,
    skipped: &BTreeSet<String>,
    files: &mut Vec<String>,
) -> Result<(), DiscoveryError> {
    let walker = WalkDir::new(root)
        .min_depth(1)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 || !entry.file_type().is_dir() {
                return true;
            }
            let Ok(relative) = entry.path().strip_prefix(root) else {
                return true;
            };
            let Some(relative) = relative.to_str() else {
                return false;
            };
            let relative = relative.replace('\\', "/");
            entry.file_name() != ".git" && !skipped.contains(&relative)
        });

    for entry in walker {
        let entry = entry.map_err(|error| {
            let path = error.path().map_or_else(
                || ".".to_owned(),
                |path| {
                    path.strip_prefix(root)
                        .ok()
                        .and_then(Path::to_str)
                        .map_or_else(|| path.display().to_string(), str::to_owned)
                },
            );
            DiscoveryError::File {
                path,
                message: format!("cannot walk directory: {error}"),
            }
        })?;
        let file_type = entry.file_type();
        if file_type.is_symlink() || !file_type.is_file() {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        let Some(relative) = relative.to_str() else {
            continue;
        };
        if !valid_repository_file_path(relative) {
            continue;
        }
        files.push(relative.to_owned());
    }
    Ok(())
}

fn valid_repository_file_path(relative: &str) -> bool {
    !relative.is_empty()
        && !relative.starts_with('/')
        && !relative.ends_with('/')
        && !relative.contains('\\')
        && !relative
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        && !relative
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
}

pub(super) fn read_repository_text(
    root: &Path,
    relative: &str,
    locator: &str,
) -> Result<String, DiscoveryError> {
    let path = revendor_core::path::safe_join(root, relative).map_err(|error| {
        DiscoveryError::diagnostic(
            relative,
            locator,
            format!("invalid repository-relative path: {error}"),
        )
    })?;
    fs::read_to_string(path).map_err(|error| {
        DiscoveryError::diagnostic(relative, locator, format!("cannot read file: {error}"))
    })
}

pub(super) fn slugify(value: &str) -> String {
    let mut slug = String::with_capacity(value.len());
    let mut pending_dash = false;
    for character in value.chars() {
        let lower = character.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(lower);
        } else {
            pending_dash = true;
        }
    }
    slug
}

pub(super) fn oci_dependency(reference: &OciReference) -> DependencySpec {
    let repository = reference.canonical_repository();
    DependencySpec {
        identity: format!("oci:{repository}"),
        preferred_name: slugify(&repository),
        explicit_name: false,
        source: DependencySourceSpec::OciImage { repository },
    }
}

pub(super) struct DependencySpec {
    pub(super) identity: String,
    pub(super) preferred_name: String,
    pub(super) explicit_name: bool,
    pub(super) source: DependencySourceSpec,
}

#[derive(Default)]
pub(super) struct Collector {
    dependencies: BTreeMap<String, DependencyBuilder>,
    names: BTreeMap<String, String>,
    locations: HashMap<(String, OccurrenceLocator), RecordedLocation>,
}

struct DependencyBuilder {
    name: String,
    explicit_name: bool,
    description: Option<String>,
    source: DependencySourceSpec,
    max_bump: Option<DependencyBump>,
    min_age: Option<String>,
    ready_after: Option<String>,
    requires_images: BTreeSet<String>,
    proofs: Vec<ProofConfig>,
    declarations: Vec<DiscoveredDeclaration>,
    occurrences: Vec<DiscoveredOccurrence>,
}

impl DependencyBuilder {
    const fn new(name: String, explicit_name: bool, source: DependencySourceSpec) -> Self {
        Self {
            name,
            explicit_name,
            description: None,
            source,
            max_bump: None,
            min_age: None,
            ready_after: None,
            requires_images: BTreeSet::new(),
            proofs: Vec::new(),
            declarations: Vec::new(),
            occurrences: Vec::new(),
        }
    }

    fn finish(mut self) -> DiscoveredDependency {
        self.declarations
            .sort_by_key(|declaration| declaration.index);
        self.occurrences.sort_by_key(occurrence_sort_key);
        DiscoveredDependency {
            name: self.name,
            description: self.description,
            source: self.source,
            max_bump: self.max_bump,
            min_age: self.min_age,
            ready_after: self.ready_after,
            requires_images: self.requires_images.into_iter().collect(),
            proofs: self.proofs,
            declarations: self.declarations,
            occurrences: self.occurrences,
        }
    }
}

struct RecordedLocation {
    identity: String,
    occurrence: DiscoveredOccurrence,
}

impl Collector {
    pub(super) fn add_occurrence(
        &mut self,
        spec: &DependencySpec,
        occurrence: DiscoveredOccurrence,
    ) -> Result<(), DiscoveryError> {
        let file = occurrence.file.clone();
        let locator = locator_label(&occurrence.locator);
        self.ensure_dependency(spec, &file, &locator)?;
        self.record_occurrence(&spec.identity, occurrence)
    }

    pub(super) fn add_declaration(
        &mut self,
        spec: &DependencySpec,
        index: usize,
        declaration: &Declaration,
        occurrence: DiscoveredOccurrence,
    ) -> Result<(), DiscoveryError> {
        let file = occurrence.file.clone();
        let locator = locator_label(&occurrence.locator);
        self.ensure_dependency(spec, &file, &locator)?;
        let Some(builder) = self.dependencies.get_mut(&spec.identity) else {
            return Err(DiscoveryError::diagnostic(
                &file,
                &locator,
                format!(
                    "internal discovery error: dependency {} was not recorded",
                    spec.identity
                ),
            ));
        };
        merge_declaration_policy(
            &mut builder.max_bump,
            declaration.max_bump.as_ref(),
            "max_bump",
            &file,
            &locator,
        )?;
        merge_declaration_policy(
            &mut builder.min_age,
            declaration.min_age.as_ref(),
            "min_age",
            &file,
            &locator,
        )?;
        merge_declaration_policy(
            &mut builder.ready_after,
            declaration.ready_after.as_ref(),
            "ready_after",
            &file,
            &locator,
        )?;
        if let Some(proof) = &declaration.proof
            && !builder.proofs.contains(proof)
        {
            builder.proofs.push(proof.clone());
        }
        builder
            .requires_images
            .extend(declaration.requires_images.iter().cloned());
        builder.declarations.push(DiscoveredDeclaration {
            index,
            file: declaration.file.clone(),
            path: declaration.path.clone(),
        });
        self.record_occurrence(&spec.identity, occurrence)
    }

    pub(super) fn ensure_locator_available(
        &self,
        file: &str,
        locator: &OccurrenceLocator,
    ) -> Result<(), DiscoveryError> {
        let key = (file.to_owned(), locator.clone());
        if let Some(existing) = self.locations.get(&key) {
            return Err(DiscoveryError::LocatorConflict {
                file: file.to_owned(),
                locator: locator_label(locator),
                detail: format!(
                    "already claimed by dependency {} with adapter {} ({:?})",
                    existing.identity,
                    existing.occurrence.adapter,
                    existing.occurrence.representation
                ),
            });
        }
        Ok(())
    }

    fn ensure_dependency(
        &mut self,
        spec: &DependencySpec,
        file: &str,
        locator: &str,
    ) -> Result<(), DiscoveryError> {
        if let Some(existing) = self.dependencies.get(&spec.identity) {
            let existing_name = existing.name.clone();
            let existing_explicit = existing.explicit_name;
            let existing_source = existing.source.clone();
            if existing_source != spec.source {
                return Err(DiscoveryError::diagnostic(
                    file,
                    locator,
                    format!(
                        "conflicting source for dependency identity {}: expected {}, found {}",
                        spec.identity,
                        describe_source(&existing_source),
                        describe_source(&spec.source)
                    ),
                ));
            }
            if existing_name == spec.preferred_name {
                if spec.explicit_name
                    && !existing_explicit
                    && let Some(builder) = self.dependencies.get_mut(&spec.identity)
                {
                    builder.explicit_name = true;
                }
                return Ok(());
            }
            if spec.explicit_name && !existing_explicit {
                if let Some(other) = self.names.get(&spec.preferred_name)
                    && other != &spec.identity
                {
                    return Err(DiscoveryError::DependencyIdCollision {
                        name: spec.preferred_name.clone(),
                        first: other.clone(),
                        second: spec.identity.clone(),
                    });
                }
                self.names.remove(&existing_name);
                self.names
                    .insert(spec.preferred_name.clone(), spec.identity.clone());
                if let Some(builder) = self.dependencies.get_mut(&spec.identity) {
                    builder.name.clone_from(&spec.preferred_name);
                    builder.explicit_name = true;
                }
                return Ok(());
            }
            if spec.explicit_name && existing_explicit {
                return Err(DiscoveryError::diagnostic(
                    file,
                    locator,
                    format!(
                        "dependency identity {} is named {existing_name:?}, not {:?}",
                        spec.identity, spec.preferred_name
                    ),
                ));
            }
            return Ok(());
        }
        if let Some(first) = self.names.get(&spec.preferred_name)
            && first != &spec.identity
        {
            return Err(DiscoveryError::DependencyIdCollision {
                name: spec.preferred_name.clone(),
                first: first.clone(),
                second: spec.identity.clone(),
            });
        }
        self.names
            .insert(spec.preferred_name.clone(), spec.identity.clone());
        self.dependencies.insert(
            spec.identity.clone(),
            DependencyBuilder::new(
                spec.preferred_name.clone(),
                spec.explicit_name,
                spec.source.clone(),
            ),
        );
        Ok(())
    }

    fn record_occurrence(
        &mut self,
        identity: &str,
        occurrence: DiscoveredOccurrence,
    ) -> Result<(), DiscoveryError> {
        let key = (occurrence.file.clone(), occurrence.locator.clone());
        let label = locator_label(&occurrence.locator);
        if let Some(existing) = self.locations.get(&key) {
            if existing.identity == identity && existing.occurrence == occurrence {
                return Ok(());
            }
            return Err(DiscoveryError::LocatorConflict {
                file: occurrence.file.clone(),
                locator: label,
                detail: format!(
                    "already claimed by dependency {} with adapter {} ({:?}), conflicting adapter {} ({:?})",
                    existing.identity,
                    existing.occurrence.adapter,
                    existing.occurrence.representation,
                    occurrence.adapter,
                    occurrence.representation
                ),
            });
        }
        let Some(builder) = self.dependencies.get_mut(identity) else {
            return Err(DiscoveryError::diagnostic(
                &occurrence.file,
                &label,
                format!("internal discovery error: unknown dependency {identity}"),
            ));
        };
        builder.occurrences.push(occurrence.clone());
        self.locations.insert(
            key,
            RecordedLocation {
                identity: identity.to_owned(),
                occurrence,
            },
        );
        Ok(())
    }

    pub(super) fn finish(self) -> Discovery {
        let mut dependencies: Vec<DiscoveredDependency> = self
            .dependencies
            .into_values()
            .map(DependencyBuilder::finish)
            .collect();
        dependencies.sort_by(|left, right| left.name.cmp(&right.name));
        Discovery { dependencies }
    }
}

fn merge_declaration_policy<T>(
    slot: &mut Option<T>,
    incoming: Option<&T>,
    field: &str,
    file: &str,
    locator: &str,
) -> Result<(), DiscoveryError>
where
    T: Clone + PartialEq + std::fmt::Debug,
{
    match (slot.as_ref(), incoming) {
        (Some(existing), Some(new)) if existing != new => Err(DiscoveryError::diagnostic(
            file,
            locator,
            format!(
                "conflicting declaration {field} values for the same dependency: {existing:?} and {new:?}"
            ),
        )),
        (None, Some(new)) => {
            *slot = Some(new.clone());
            Ok(())
        }
        _ => Ok(()),
    }
}

fn describe_source(source: &DependencySourceSpec) -> String {
    match source {
        DependencySourceSpec::GitHubRelease { repository, tag } => {
            format!("github.release {repository} ({tag})")
        }
        DependencySourceSpec::GitHubTags { repository, tag } => {
            format!("github.tags {repository} ({tag})")
        }
        DependencySourceSpec::OciImage { repository } => format!("oci.image {repository}"),
        DependencySourceSpec::Declaration { source } => match source {
            DependencySource::GitHubRelease { repository, tag } => {
                format!("declaration github.release {repository} ({tag})")
            }
            DependencySource::GitHubTags { repository, tag } => {
                format!("declaration github.tags {repository} ({tag})")
            }
        },
    }
}

fn occurrence_sort_key(occurrence: &DiscoveredOccurrence) -> (String, String, String, String) {
    (
        occurrence.file.clone(),
        locator_label(&occurrence.locator),
        occurrence.adapter.clone(),
        occurrence.observed.raw.clone(),
    )
}

pub(super) fn locator_label(locator: &OccurrenceLocator) -> String {
    match locator {
        OccurrenceLocator::YamlScalar { path } => {
            format!("yaml-scalar {}", path_label(path))
        }
        OccurrenceLocator::ArtifactHubImage { path, entry } => {
            format!("artifact-hub-image {} entry {entry:?}", path_label(path))
        }
        OccurrenceLocator::WorkflowEnv { scope, layout } => {
            format!(
                "workflow-env {} {}",
                workflow_scope_label(scope),
                workflow_layout_label(layout)
            )
        }
        OccurrenceLocator::ImageRefFile {} => "image-ref-file".to_owned(),
    }
}

fn path_label(path: &[String]) -> String {
    YamlPath::new(path.iter().cloned()).to_string()
}

fn workflow_scope_label(scope: &WorkflowScope) -> String {
    match scope {
        WorkflowScope::Workflow {} => "workflow".to_owned(),
        WorkflowScope::Job { job } => format!("job.{job}"),
        WorkflowScope::Step { job, step } => format!("job.{job}.step[{step:?}]"),
    }
}

fn workflow_layout_label(layout: &WorkflowEnvLayout) -> String {
    match layout {
        WorkflowEnvLayout::Inline { env } => format!("inline({env})"),
        WorkflowEnvLayout::SplitImageDigest {
            image_env,
            digest_env,
        } => format!("split-image-digest({image_env},{digest_env})"),
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env,
            tag_env,
            digest_env,
        } => format!("split-repository-tag-digest({repository_env},{tag_env},{digest_env})"),
    }
}
