//! Canonical recipe hashing for live dependency check drift.
//!
//! A recipe hash captures how a dependency is declared and updated, not the
//! values currently observed in repository files. Occurrences and their
//! observed values are excluded so value drift is reported by the normal lock
//! check, while recipe drift (a changed source, policy, proof, required image,
//! declaration, or dependency name) changes the hash.

use std::collections::BTreeSet;

use revendor_core::digest;
use revendor_core::{DependencyBump, DependencySettings, ProofConfig};
use serde::Serialize;
use thiserror::Error;

use crate::discovery::{DependencySourceSpec, DiscoveredDeclaration, DiscoveredDependency};

/// Failure while computing a dependency recipe hash.
#[derive(Debug, Error)]
#[must_use]
pub enum RecipeError {
    /// The canonical recipe could not be serialized.
    #[error("failed to serialize dependency recipe: {0}")]
    Serialize(#[from] serde_json::Error),
}

/// Returns the canonical recipe hash for a discovered dependency.
///
/// The result is `sha256:<64 lowercase hex>` over a deterministic JSON encoding
/// of the dependency's name, source, effective policy (`max_bump`, `min_age`,
/// and `ready_after` after applying `defaults`), required images, proofs, and
/// declaration metadata. Ordering is canonical and does not depend on the input
/// vector order or catalog declaration indices. Occurrences and observed values
/// are intentionally excluded, as is the human-readable `description`.
///
/// # Errors
///
/// Returns [`RecipeError`] if the canonical recipe cannot be serialized.
pub fn recipe_hash(
    dependency: &DiscoveredDependency,
    defaults: &DependencySettings,
) -> Result<String, RecipeError> {
    let requires_images: Vec<&str> = dependency
        .requires_images
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut proofs: Vec<(String, &ProofConfig)> = dependency
        .proofs
        .iter()
        .map(|proof| Ok((serde_json::to_string(proof)?, proof)))
        .collect::<Result<_, RecipeError>>()?;
    proofs.sort_by(|left, right| left.0.cmp(&right.0));
    let proofs: Vec<&ProofConfig> = proofs.into_iter().map(|(_, proof)| proof).collect();
    let mut declarations: Vec<HashedDeclaration<'_>> = dependency
        .declarations
        .iter()
        .map(HashedDeclaration::from)
        .collect();
    declarations.sort_by(|left, right| {
        left.file
            .cmp(right.file)
            .then_with(|| left.path.cmp(right.path))
    });
    let recipe = Recipe {
        name: &dependency.name,
        source: &dependency.source,
        max_bump: dependency.max_bump.unwrap_or(defaults.max_bump),
        min_age: dependency.min_age.as_deref().unwrap_or(&defaults.min_age),
        ready_after: dependency
            .ready_after
            .as_deref()
            .unwrap_or(&defaults.ready_after),
        requires_images,
        proofs,
        declarations,
    };
    let bytes = serde_json::to_vec(&recipe)?;
    Ok(format!("sha256:{}", digest::sha256_hex(&bytes)))
}

#[derive(Serialize)]
struct Recipe<'dependency> {
    name: &'dependency str,
    source: &'dependency DependencySourceSpec,
    max_bump: DependencyBump,
    min_age: &'dependency str,
    ready_after: &'dependency str,
    requires_images: Vec<&'dependency str>,
    proofs: Vec<&'dependency ProofConfig>,
    declarations: Vec<HashedDeclaration<'dependency>>,
}

#[derive(Serialize)]
struct HashedDeclaration<'dependency> {
    file: &'dependency str,
    path: &'dependency [String],
}

impl<'dependency> From<&'dependency DiscoveredDeclaration> for HashedDeclaration<'dependency> {
    fn from(declaration: &'dependency DiscoveredDeclaration) -> Self {
        Self {
            file: &declaration.file,
            path: &declaration.path,
        }
    }
}

#[cfg(test)]
mod tests {
    use revendor_core::{
        DependencyBump, DependencySettings, OccurrenceLocator, OccurrenceValue, PinPolicy,
        ProofConfig, Representation,
    };

    use crate::discovery::{
        DependencySourceSpec, DiscoveredDeclaration, DiscoveredDependency, DiscoveredOccurrence,
    };

    fn recipe(dependency: &DiscoveredDependency, defaults: &DependencySettings) -> String {
        super::recipe_hash(dependency, defaults).expect("recipe hash")
    }

    fn sample_dependency() -> DiscoveredDependency {
        DiscoveredDependency {
            name: "demo".to_owned(),
            description: Some("Demo dependency".to_owned()),
            source: DependencySourceSpec::GitHubRelease {
                repository: "owner/demo".to_owned(),
                tag: "v{version}".to_owned(),
            },
            max_bump: None,
            min_age: None,
            ready_after: None,
            requires_images: vec!["ghcr.io/owner/demo".to_owned()],
            proofs: vec![ProofConfig::HelmRender {
                chart: "charts/demo".to_owned(),
                release: Some("demo".to_owned()),
                values: vec!["values.yaml".to_owned()],
            }],
            declarations: vec![DiscoveredDeclaration {
                index: 0,
                file: "apps/demo/values.yaml".to_owned(),
                path: vec!["image".to_owned(), "tag".to_owned()],
            }],
            occurrences: vec![DiscoveredOccurrence {
                file: "apps/demo/values.yaml".to_owned(),
                adapter: "helm.values.version".to_owned(),
                adapter_version: 1,
                locator: OccurrenceLocator::YamlScalar {
                    path: vec!["image".to_owned(), "tag".to_owned()],
                },
                representation: Representation::Version,
                pin: None,
                artifact: None,
                observed: OccurrenceValue {
                    raw: "1.0.0".to_owned(),
                    version: Some("1.0.0".to_owned()),
                    tag: None,
                    digest: None,
                },
            }],
        }
    }

    fn assert_recipe_hash(value: &str) {
        let hex = value.strip_prefix("sha256:").expect("sha256 prefix");
        assert_eq!(hex.len(), 64, "{value}");
        assert!(
            hex.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "{value}"
        );
    }

    #[test]
    fn recipe_hash_is_deterministic_and_canonically_ordered() {
        let defaults = DependencySettings::default();
        let dependency = sample_dependency();
        let digest = recipe(&dependency, &defaults);
        assert_recipe_hash(&digest);
        assert_eq!(recipe(&dependency, &defaults), digest);

        let mut reordered = dependency.clone();
        reordered.proofs.push(ProofConfig::HelmRender {
            chart: "charts/extra".to_owned(),
            release: None,
            values: Vec::new(),
        });
        let mut reversed_proofs = reordered.clone();
        reversed_proofs.proofs.reverse();
        assert_eq!(
            recipe(&reordered, &defaults),
            recipe(&reversed_proofs, &defaults)
        );

        let mut reordered_images = dependency.clone();
        reordered_images.requires_images = vec![
            "ghcr.io/owner/extra".to_owned(),
            "ghcr.io/owner/demo".to_owned(),
        ];
        let mut reversed_images = reordered_images.clone();
        reversed_images.requires_images.reverse();
        assert_eq!(
            recipe(&reordered_images, &defaults),
            recipe(&reversed_images, &defaults)
        );

        let mut reordered_declarations = dependency;
        reordered_declarations
            .declarations
            .push(DiscoveredDeclaration {
                index: 1,
                file: "other/values.yaml".to_owned(),
                path: vec!["version".to_owned()],
            });
        let mut reversed_declarations = reordered_declarations.clone();
        reversed_declarations.declarations.reverse();
        assert_eq!(
            recipe(&reordered_declarations, &defaults),
            recipe(&reversed_declarations, &defaults)
        );
    }

    #[test]
    fn recipe_hash_changes_for_name_source_and_declaration_metadata() {
        let defaults = DependencySettings::default();
        let dependency = sample_dependency();
        let baseline = recipe(&dependency, &defaults);

        let mut changed = dependency.clone();
        changed.name = "other".to_owned();
        assert_ne!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.source = DependencySourceSpec::GitHubRelease {
            repository: "owner/other".to_owned(),
            tag: "v{version}".to_owned(),
        };
        assert_ne!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.source = DependencySourceSpec::GitHubRelease {
            repository: "owner/demo".to_owned(),
            tag: "release-{version}".to_owned(),
        };
        assert_ne!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.source = DependencySourceSpec::OciImage {
            repository: "ghcr.io/owner/demo".to_owned(),
        };
        assert_ne!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.declarations[0].file = "apps/other/values.yaml".to_owned();
        assert_ne!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.declarations[0].path = vec!["image".to_owned(), "version".to_owned()];
        assert_ne!(recipe(&changed, &defaults), baseline);

        let mut changed = dependency;
        changed.declarations[0].index = 1;
        assert_eq!(recipe(&changed, &defaults), baseline);
    }

    #[test]
    fn recipe_hash_changes_for_effective_policy_overrides_and_defaults() {
        let defaults = DependencySettings::default();
        let dependency = sample_dependency();
        let baseline = recipe(&dependency, &defaults);

        let mut changed = dependency.clone();
        changed.max_bump = Some(DependencyBump::Patch);
        assert_ne!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.min_age = Some("1h".to_owned());
        assert_ne!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.ready_after = Some("5m".to_owned());
        assert_ne!(recipe(&changed, &defaults), baseline);

        let mut changed_defaults = defaults.clone();
        changed_defaults.max_bump = DependencyBump::Major;
        assert_ne!(recipe(&dependency, &changed_defaults), baseline);

        changed_defaults = defaults.clone();
        changed_defaults.min_age = "2h".to_owned();
        assert_ne!(recipe(&dependency, &changed_defaults), baseline);

        changed_defaults = defaults.clone();
        changed_defaults.ready_after = "30m".to_owned();
        assert_ne!(recipe(&dependency, &changed_defaults), baseline);

        // An explicit override that matches the default has the same effective
        // policy, and a matching override is unaffected by changing the default.
        let mut explicit_default = dependency.clone();
        explicit_default.max_bump = Some(DependencyBump::Minor);
        assert_eq!(recipe(&explicit_default, &defaults), baseline);
        let mut explicit_override = dependency;
        explicit_override.max_bump = Some(DependencyBump::Patch);
        let override_defaults = DependencySettings::default();
        let mut other_defaults = override_defaults.clone();
        other_defaults.max_bump = DependencyBump::Major;
        assert_eq!(
            recipe(&explicit_override, &override_defaults),
            recipe(&explicit_override, &other_defaults)
        );
    }

    #[test]
    fn recipe_hash_changes_for_proof_and_required_images() {
        let defaults = DependencySettings::default();
        let dependency = sample_dependency();
        let baseline = recipe(&dependency, &defaults);

        let mut changed = dependency.clone();
        changed.proofs = vec![ProofConfig::HelmRender {
            chart: "charts/other".to_owned(),
            release: Some("demo".to_owned()),
            values: vec!["values.yaml".to_owned()],
        }];
        assert_ne!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.proofs = vec![ProofConfig::HelmRender {
            chart: "charts/demo".to_owned(),
            release: Some("other".to_owned()),
            values: vec!["values.yaml".to_owned()],
        }];
        assert_ne!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.proofs = vec![ProofConfig::HelmRender {
            chart: "charts/demo".to_owned(),
            release: Some("demo".to_owned()),
            values: vec!["other.yaml".to_owned()],
        }];
        assert_ne!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.proofs.push(ProofConfig::HelmRender {
            chart: "charts/extra".to_owned(),
            release: None,
            values: Vec::new(),
        });
        assert_ne!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.requires_images = vec!["ghcr.io/owner/other".to_owned()];
        assert_ne!(recipe(&changed, &defaults), baseline);

        let mut changed = dependency;
        changed
            .requires_images
            .push("ghcr.io/owner/extra".to_owned());
        assert_ne!(recipe(&changed, &defaults), baseline);
    }

    #[test]
    fn recipe_hash_ignores_observed_values_occurrences_and_description() {
        let defaults = DependencySettings::default();
        let dependency = sample_dependency();
        let baseline = recipe(&dependency, &defaults);

        let mut changed = dependency.clone();
        changed.occurrences[0].observed = OccurrenceValue {
            raw: "9.9.9".to_owned(),
            version: Some("9.9.9".to_owned()),
            tag: Some("9.9.9".to_owned()),
            digest: Some(format!("sha256:{}", "a".repeat(64))),
        };
        assert_eq!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.occurrences[0].file = "other/values.yaml".to_owned();
        changed.occurrences[0].locator = OccurrenceLocator::YamlScalar {
            path: vec!["other".to_owned()],
        };
        changed.occurrences[0].pin = Some(PinPolicy::Tag);
        assert_eq!(recipe(&changed, &defaults), baseline);

        changed = dependency.clone();
        changed.occurrences.clear();
        assert_eq!(recipe(&changed, &defaults), baseline);

        let mut changed = dependency;
        changed.description = Some("Changed description".to_owned());
        assert_eq!(recipe(&changed, &defaults), baseline);
    }
}
