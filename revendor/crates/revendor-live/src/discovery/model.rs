//! Discovered dependency model types and wire representations.

use revendor_core::{
    DependencyBump, DependencySource, OccurrenceLocator, OccurrenceValue, PinPolicy, ProofConfig,
    Representation,
};
use serde::{Deserialize, Serialize};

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
