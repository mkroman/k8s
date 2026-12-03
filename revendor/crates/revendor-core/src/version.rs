//! Version selection, breaking-change policy, and duration parsing.

use semver::Version;

use crate::catalog::Breaking;
use crate::error::{CoreError, Result};
use crate::release::ReleaseInfo;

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
pub fn is_breaking(current: &Version, candidate: &Version, mode: Breaking) -> bool {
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

/// Parses a duration such as `0s`, `10m`, `3d`, or `1h30m` into seconds.
pub fn parse_duration(text: &str) -> Result<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Catalog {
            message: "duration is empty".to_owned(),
        });
    }
    if trimmed == "0" {
        return Ok(0);
    }
    let mut total: i64 = 0;
    let mut digits = String::new();
    let mut unit_seen = false;
    for character in trimmed.chars() {
        if character.is_ascii_digit() {
            digits.push(character);
            continue;
        }
        let value: i64 = digits.parse().map_err(|_| CoreError::Catalog {
            message: format!("invalid duration {text:?}"),
        })?;
        digits.clear();
        let seconds = match character {
            's' => 1,
            'm' => 60,
            'h' => 60 * 60,
            'd' => 24 * 60 * 60,
            'w' => 7 * 24 * 60 * 60,
            _ => {
                return Err(CoreError::Catalog {
                    message: format!("invalid duration unit {character:?} in {text:?}"),
                });
            }
        };
        total = total
            .checked_add(value.saturating_mul(seconds))
            .ok_or_else(|| CoreError::Catalog {
                message: format!("duration {text:?} overflows"),
            })?;
        unit_seen = true;
    }
    if !digits.is_empty() || !unit_seen {
        return Err(CoreError::Catalog {
            message: format!("invalid duration {text:?}"),
        });
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> Version {
        text.parse().expect("valid semver")
    }

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration("0s").expect("zero"), 0);
        assert_eq!(parse_duration("10m").expect("minutes"), 600);
        assert_eq!(parse_duration("1h30m").expect("compound"), 5400);
        assert_eq!(parse_duration("3d").expect("days"), 259_200);
        assert!(parse_duration("10").is_err());
        assert!(parse_duration("1x").is_err());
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
