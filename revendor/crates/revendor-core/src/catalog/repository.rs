//! Platform-qualified upstream repository identities.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::SourcePlatform;

/// A repository identity that is stable across platforms and cache entries.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "RepositoryIdWire")]
pub struct RepositoryId {
    platform: SourcePlatform,
    locator: String,
}

/// Deserialization form that runs the same validation as [`RepositoryId::new`].
#[derive(Deserialize)]
struct RepositoryIdWire {
    platform: SourcePlatform,
    locator: String,
}

impl TryFrom<RepositoryIdWire> for RepositoryId {
    type Error = RepositoryIdError;

    fn try_from(wire: RepositoryIdWire) -> Result<Self, Self::Error> {
        Self::new(wire.platform, wire.locator)
    }
}

impl RepositoryId {
    /// Builds a repository identity from a platform and a platform-specific
    /// locator such as `owner/name` or `group/subgroup/project`.
    ///
    /// The locator is persisted in cache keys, so callers must pass a
    /// sanitized identity: no credentials, query strings or fragments for
    /// platforms whose locator is a URL.
    ///
    /// # Errors
    ///
    /// Returns [`RepositoryIdError`] when the locator is empty or contains
    /// surrounding whitespace or control characters.
    pub fn new(
        platform: SourcePlatform,
        locator: impl Into<String>,
    ) -> Result<Self, RepositoryIdError> {
        let locator = locator.into();
        if locator.trim().is_empty() {
            return Err(RepositoryIdError::EmptyLocator { platform });
        }
        if locator.trim() != locator {
            return Err(RepositoryIdError::SurroundingWhitespace { locator });
        }
        if locator.chars().any(char::is_control) {
            return Err(RepositoryIdError::ControlCharacter { locator });
        }
        Ok(Self { platform, locator })
    }

    /// Builds a GitHub repository identity.
    ///
    /// # Errors
    ///
    /// Returns [`RepositoryIdError`] when the locator is invalid.
    pub fn github(locator: impl Into<String>) -> Result<Self, RepositoryIdError> {
        Self::new(SourcePlatform::GitHub, locator)
    }

    /// Returns the protocol family.
    #[must_use]
    pub const fn platform(&self) -> SourcePlatform {
        self.platform
    }

    /// Returns the platform-specific repository locator.
    #[must_use]
    pub fn locator(&self) -> &str {
        &self.locator
    }

    /// Returns the canonical `platform:locator` form used in diagnostics.
    #[must_use]
    pub fn canonical(&self) -> String {
        format!("{}:{}", self.platform, self.locator)
    }
}

impl fmt::Display for RepositoryId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.canonical())
    }
}

/// Errors raised while building a [`RepositoryId`].
#[derive(Debug, Error)]
pub enum RepositoryIdError {
    /// The locator is empty.
    #[error("source platform {platform} needs a non-empty repository locator")]
    EmptyLocator {
        /// The platform whose locator is empty.
        platform: SourcePlatform,
    },
    /// The locator has leading or trailing whitespace.
    #[error("repository locator {locator:?} has surrounding whitespace")]
    SurroundingWhitespace {
        /// The offending locator.
        locator: String,
    },
    /// The locator contains control characters.
    #[error("repository locator {locator:?} contains control characters")]
    ControlCharacter {
        /// The offending locator.
        locator: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_platform_and_locator() -> Result<(), RepositoryIdError> {
        let repository = RepositoryId::github("argoproj/argo-cd")?;
        assert_eq!(repository.platform(), SourcePlatform::GitHub);
        assert_eq!(repository.locator(), "argoproj/argo-cd");
        assert_eq!(repository.canonical(), "github:argoproj/argo-cd");
        assert_eq!(repository.to_string(), "github:argoproj/argo-cd");
        Ok(())
    }

    #[test]
    fn different_platforms_do_not_collide() -> Result<(), RepositoryIdError> {
        let github = RepositoryId::new(SourcePlatform::GitHub, "owner/name")?;
        let gitlab = RepositoryId::new(SourcePlatform::GitLab, "owner/name")?;
        assert_ne!(github, gitlab);
        Ok(())
    }

    #[test]
    fn deserialization_runs_the_same_validation() {
        let valid = r#"{"platform":"github","locator":"owner/name"}"#;
        let repository: RepositoryId = serde_json::from_str(valid).expect("valid repository");
        assert_eq!(repository.canonical(), "github:owner/name");
        let invalid = r#"{"platform":"github","locator":" owner/name"}"#;
        assert!(serde_json::from_str::<RepositoryId>(invalid).is_err());
    }

    #[test]
    fn rejects_invalid_locators() {
        assert!(RepositoryId::github("").is_err());
        assert!(RepositoryId::github(" owner/name").is_err());
        assert!(RepositoryId::github("owner/name\n").is_err());
    }
}
