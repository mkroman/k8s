//! Upstream protocol families.

use std::fmt::{Display, Formatter, Result as FmtResult};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The protocol family an upstream repository belongs to.
///
/// The serde names are deliberately explicit instead of using
/// `rename_all = "kebab-case"`: serde would serialize `GitHub` as `git-hub`
/// and `GitLab` as `git-lab`. These strings are part of cache keys and on-disk
/// cache metadata, so they must remain stable across releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SourcePlatform {
    /// GitHub and GitHub Enterprise.
    #[serde(rename = "github")]
    GitHub,
    /// GitLab and self-hosted GitLab instances.
    #[serde(rename = "gitlab")]
    GitLab,
    /// Forgejo, Gitea and compatible forges.
    #[serde(rename = "forgejo")]
    Forgejo,
    /// A generic HTTP resource.
    #[serde(rename = "http")]
    Http,
    /// An OCI registry.
    #[serde(rename = "oci")]
    Oci,
}

impl SourcePlatform {
    /// Returns the stable name used in catalogues and cache keys.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::Forgejo => "forgejo",
            Self::Http => "http",
            Self::Oci => "oci",
        }
    }
}

impl Display for SourcePlatform {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for SourcePlatform {
    type Err = SourcePlatformError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "github" => Ok(Self::GitHub),
            "gitlab" => Ok(Self::GitLab),
            "forgejo" => Ok(Self::Forgejo),
            "http" => Ok(Self::Http),
            "oci" => Ok(Self::Oci),
            other => Err(SourcePlatformError::Unknown {
                platform: other.to_owned(),
            }),
        }
    }
}

/// Errors raised while parsing a [`SourcePlatform`].
#[derive(Debug, Error)]
#[must_use]
pub enum SourcePlatformError {
    /// The platform name is not one of the supported protocol families.
    #[error("unknown source platform {platform:?}")]
    Unknown {
        /// The unrecognised platform name.
        platform: String,
    },
}

#[cfg(test)]
mod tests {
    use serde_json::Error as JsonError;

    use super::SourcePlatform;

    #[test]
    fn serializes_explicit_platform_names() -> Result<(), JsonError> {
        let cases = [
            (SourcePlatform::GitHub, "github"),
            (SourcePlatform::GitLab, "gitlab"),
            (SourcePlatform::Forgejo, "forgejo"),
            (SourcePlatform::Http, "http"),
            (SourcePlatform::Oci, "oci"),
        ];
        for (platform, expected) in cases {
            assert_eq!(serde_json::to_string(&platform)?, format!("\"{expected}\""));
            assert_eq!(platform.as_str(), expected);
            assert_eq!(platform.to_string(), expected);
        }
        Ok(())
    }

    #[test]
    fn parses_platform_names() {
        assert_eq!(
            "github".parse::<SourcePlatform>().expect("github"),
            SourcePlatform::GitHub
        );
        assert!(
            "git-hub".parse::<SourcePlatform>().is_err(),
            "`rename_all = \"kebab-case\"` would make `git-hub` a valid platform name"
        );
        assert!(
            "GitHub".parse::<SourcePlatform>().is_err(),
            "platform names are case-sensitive"
        );
    }
}
