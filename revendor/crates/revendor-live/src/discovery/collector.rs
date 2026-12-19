//! Dependency identity, occurrence aggregation, and declaration policy merging.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Debug;

use revendor_core::{
    Declaration, DependencyBump, DependencySource, OccurrenceLocator, ProofConfig,
};

use crate::oci::OciReference;

use super::error::DiscoveryError;
use super::locator;
use super::model::{
    DependencySourceSpec, DiscoveredDeclaration, DiscoveredDependency, DiscoveredOccurrence,
    Discovery,
};

pub(crate) fn slugify(value: &str) -> String {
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

pub(crate) fn oci_dependency(reference: &OciReference) -> DependencySpec {
    let repository = reference.canonical_repository();
    DependencySpec {
        identity: format!("oci:{repository}"),
        preferred_name: slugify(&repository),
        explicit_name: false,
        source: DependencySourceSpec::OciImage { repository },
    }
}

pub(crate) struct DependencySpec {
    pub(crate) identity: String,
    pub(crate) preferred_name: String,
    pub(crate) explicit_name: bool,
    pub(crate) source: DependencySourceSpec,
}

#[derive(Default)]
pub(crate) struct Collector {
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
    pub(crate) fn add_occurrence(
        &mut self,
        spec: &DependencySpec,
        occurrence: DiscoveredOccurrence,
    ) -> Result<(), DiscoveryError> {
        let file = &occurrence.file;
        let locator = locator::locator_label(&occurrence.locator);
        self.ensure_dependency(spec, file, &locator)?;
        self.record_occurrence(&spec.identity, occurrence)
    }

    pub(crate) fn add_declaration(
        &mut self,
        spec: &DependencySpec,
        index: usize,
        declaration: &Declaration,
        occurrence: DiscoveredOccurrence,
    ) -> Result<(), DiscoveryError> {
        let file = &occurrence.file;
        let locator = locator::locator_label(&occurrence.locator);
        self.ensure_dependency(spec, file, &locator)?;
        let Some(builder) = self.dependencies.get_mut(&spec.identity) else {
            return Err(DiscoveryError::diagnostic(
                file,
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
            file,
            &locator,
        )?;
        merge_declaration_policy(
            &mut builder.min_age,
            declaration.min_age.as_ref(),
            "min_age",
            file,
            &locator,
        )?;
        merge_declaration_policy(
            &mut builder.ready_after,
            declaration.ready_after.as_ref(),
            "ready_after",
            file,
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

    pub(crate) fn ensure_locator_available(
        &self,
        file: &str,
        locator: &OccurrenceLocator,
    ) -> Result<(), DiscoveryError> {
        let key = (file.to_owned(), locator.clone());
        if let Some(existing) = self.locations.get(&key) {
            return Err(DiscoveryError::LocatorConflict {
                file: file.to_owned(),
                locator: locator::locator_label(locator),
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
            if existing.source != spec.source {
                return Err(DiscoveryError::diagnostic(
                    file,
                    locator,
                    format!(
                        "conflicting source for dependency identity {}: expected {}, found {}",
                        spec.identity,
                        describe_source(&existing.source),
                        describe_source(&spec.source)
                    ),
                ));
            }
            let existing_explicit = existing.explicit_name;
            if existing.name == spec.preferred_name {
                if spec.explicit_name
                    && !existing_explicit
                    && let Some(builder) = self.dependencies.get_mut(&spec.identity)
                {
                    builder.explicit_name = true;
                }
                return Ok(());
            }
            let existing_name = existing.name.clone();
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
        let label = locator::locator_label(&occurrence.locator);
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

    pub(crate) fn finish(self) -> Discovery {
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
    T: Clone + PartialEq + Debug,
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
        locator::locator_label(&occurrence.locator),
        occurrence.adapter.clone(),
        occurrence.observed.raw.clone(),
    )
}
