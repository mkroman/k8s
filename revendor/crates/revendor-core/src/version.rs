//! Release version selection and breaking-change policy.
//!
//! Duration parsing lives in [`crate::duration`].

use semver::Version;
use serde::Deserialize;

use crate::release::ReleaseInfo;

/// Duration types are defined in [`crate::duration`].
pub use crate::duration::{DurationError, parse_duration};

/// How a version bump is classified as breaking.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Breaking {
    /// Only the major component is breaking; 0.x minors are allowed.
    #[default]
    Major,
    /// The first non-zero component is breaking, as in cargo's caret ranges.
    Caret,
}

/// A release tag parsed into a semantic version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Parsed version.
    pub version: Version,
    /// Upstream tag.
    pub tag: String,
    /// Release URL, when the source has one.
    pub release_url: Option<String>,
}

/// Parses a release tag with the configured prefix.
#[must_use]
pub fn parse_tag(tag: &str, prefix: &str) -> Option<Version> {
    tag.strip_prefix(prefix)?.parse().ok()
}

/// Returns the semver candidates from a release list, newest first.
#[must_use]
pub fn candidates(releases: &[ReleaseInfo], prefix: &str, repository: &str) -> Vec<Candidate> {
    let mut candidates: Vec<Candidate> = releases
        .iter()
        .filter(|release| !release.draft && !release.prerelease)
        .filter_map(|release| {
            let version = parse_tag(&release.tag, prefix)?;
            Some(Candidate {
                version,
                tag: release.tag.clone(),
                release_url: Some(format!(
                    "https://github.com/{repository}/releases/tag/{}",
                    release.tag
                )),
            })
        })
        .collect();
    candidates.sort_by(|left, right| right.version.cmp(&left.version));
    candidates
}

/// Returns the newest candidate that is allowed by the breaking-change policy.
#[must_use]
pub fn latest_allowed<'a>(
    candidates: &'a [Candidate],
    current: &Version,
    mode: Breaking,
    allow_major: bool,
) -> Option<&'a Candidate> {
    candidates
        .iter()
        .filter(|candidate| candidate.version > *current)
        .find(|candidate| allow_major || !is_breaking(current, &candidate.version, mode))
}

/// Returns whether moving from `current` to `candidate` is breaking.
#[must_use]
pub const fn is_breaking(current: &Version, candidate: &Version, mode: Breaking) -> bool {
    match mode {
        Breaking::Major => candidate.major != current.major,
        Breaking::Caret => {
            if current.major > 0 {
                candidate.major != current.major
            } else if current.minor > 0 {
                candidate.major != 0 || candidate.minor != current.minor
            } else {
                candidate.major != 0 || candidate.minor != 0 || candidate.patch != current.patch
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> Version {
        text.parse().expect("valid semver")
    }

    #[test]
    fn major_policy_allows_zero_minors() {
        let current = version("0.94.1");
        assert!(!is_breaking(&current, &version("0.95.2"), Breaking::Major));
        assert!(is_breaking(&current, &version("1.0.0"), Breaking::Major));
    }

    #[test]
    fn caret_policy_treats_zero_minors_as_breaking() {
        let current = version("0.94.1");
        assert!(is_breaking(&current, &version("0.95.2"), Breaking::Caret));
        assert!(!is_breaking(&current, &version("0.94.2"), Breaking::Caret));
        let stable = version("3.6.3");
        assert!(!is_breaking(&stable, &version("3.7.0"), Breaking::Caret));
        assert!(is_breaking(&stable, &version("4.0.0"), Breaking::Caret));
    }

    #[test]
    fn selects_the_newest_allowed_candidate() {
        let candidates = vec![
            Candidate {
                version: version("2.0.0"),
                tag: "v2.0.0".to_owned(),
                release_url: None,
            },
            Candidate {
                version: version("1.2.0"),
                tag: "v1.2.0".to_owned(),
                release_url: None,
            },
        ];
        let current = version("1.0.0");
        let allowed = latest_allowed(&candidates, &current, Breaking::Major, false)
            .expect("a candidate is allowed");
        assert_eq!(allowed.version, version("1.2.0"));
        let allowed =
            latest_allowed(&candidates, &current, Breaking::Major, true).expect("major allowed");
        assert_eq!(allowed.version, version("2.0.0"));
    }
}
