//! Shared rendered profile types for Helm and Kustomize renders.
//!
//! Both rendering stages produce [`RenderedUnit`] values so downstream
//! policies can treat Helm chart profiles and Kustomize catalogue profiles
//! uniformly. Kustomize profile units reuse the catalogue application name as
//! their release-name field because Kustomize builds have no Helm release.

use std::fmt;
use std::path::PathBuf;

/// The rendering profile of one target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Profile {
    /// Chart defaults with no catalogue values.
    Default,
    /// Production catalogue values or the Kustomize source path.
    Prod,
    /// Production values plus shared and chart kind values, or the Kustomize
    /// kind overlay when present.
    Kind,
    /// Kind values plus the declared upgrade baseline (Helm only).
    UpgradeFrom,
}

impl Profile {
    /// Returns the lowercase profile name used in subjects and filenames.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Prod => "prod",
            Self::Kind => "kind",
            Self::UpgradeFrom => "upgrade-from",
        }
    }
}

impl fmt::Display for Profile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One successful profile render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedUnit {
    /// A human-readable subject such as `app stalwart (prod)`.
    pub subject: String,
    /// The catalogue application name, or `None` for a repository chart.
    pub app: Option<String>,
    /// The rendering profile.
    pub profile: Profile,
    /// The chart or Kustomize source directory relative to the repository
    /// root.
    pub source_dir: PathBuf,
    /// The Helm release name, or the catalogue application name for Kustomize
    /// profile renders.
    pub release_name: String,
    /// The configured namespace.
    pub namespace: String,
    /// The raw rendered YAML stream.
    pub raw_yaml: String,
}
