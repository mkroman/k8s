//! Version selection, breaking-change policy, and duration parsing.

use semver::Version;
use thiserror::Error;

use crate::catalog::Breaking;
use crate::error::{CoreError, Result};
use crate::release::ReleaseInfo;

/// A duration string is not valid.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DurationError {
    /// The duration is empty or contains only whitespace.
    #[error("duration is empty")]
    Empty,
    /// The duration is missing a value or unit.
    #[error("invalid duration {text:?}")]
    Invalid {
        /// The offending duration text.
        text: String,
    },
    /// The duration uses a unit other than `s`, `m`, `h`, `d`, or `w`.
    #[error("invalid duration unit {unit:?} in {text:?}")]
    UnknownUnit {
        /// The unsupported unit character.
        unit: char,
        /// The offending duration text.
        text: String,
    },
    /// The duration uses the same unit more than once.
    #[error("repeated duration unit {unit:?} in {text:?}")]
    RepeatedUnit {
        /// The repeated unit character.
        unit: char,
        /// The offending duration text.
        text: String,
    },
    /// The duration does not fit in an `i64` number of seconds.
    #[error("duration {text:?} overflows")]
    Overflow {
        /// The offending duration text.
        text: String,
    },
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

/// Parses a duration such as `0s`, `10m`, `3d`, or `1h30m` into seconds.
///
/// Surrounding whitespace is ignored. Each unit (`s`, `m`, `h`, `d`, `w`) may
/// appear at most once in a compound duration.
///
/// # Errors
///
/// Returns [`CoreError`] wrapping a [`DurationError`] when `text` is empty,
/// is missing digits or a unit, uses an unknown unit, repeats a unit, or
/// overflows an `i64` number of seconds.
pub fn parse_duration(text: &str) -> Result<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(CoreError::from(DurationError::Empty));
    }
    if trimmed == "0" {
        return Ok(0);
    }
    let mut total: i64 = 0;
    let mut digits = String::new();
    let mut seen_units = [false; 5];
    let mut unit_seen = false;
    for character in trimmed.chars() {
        if character.is_ascii_digit() {
            digits.push(character);
            continue;
        }
        if digits.is_empty() {
            return Err(CoreError::from(DurationError::Invalid {
                text: text.to_owned(),
            }));
        }
        let (slot, seconds) = match character {
            's' => (0, 1),
            'm' => (1, 60),
            'h' => (2, 60 * 60),
            'd' => (3, 24 * 60 * 60),
            'w' => (4, 7 * 24 * 60 * 60),
            _ => {
                return Err(CoreError::from(DurationError::UnknownUnit {
                    unit: character,
                    text: text.to_owned(),
                }));
            }
        };
        if seen_units[slot] {
            return Err(CoreError::from(DurationError::RepeatedUnit {
                unit: character,
                text: text.to_owned(),
            }));
        }
        seen_units[slot] = true;
        let value: i64 = digits.parse().map_err(|_| {
            CoreError::from(DurationError::Overflow {
                text: text.to_owned(),
            })
        })?;
        digits.clear();
        total = value
            .checked_mul(seconds)
            .and_then(|scaled| total.checked_add(scaled))
            .ok_or_else(|| {
                CoreError::from(DurationError::Overflow {
                    text: text.to_owned(),
                })
            })?;
        unit_seen = true;
    }
    if !digits.is_empty() || !unit_seen {
        return Err(CoreError::from(DurationError::Invalid {
            text: text.to_owned(),
        }));
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::CatalogError;

    fn version(text: &str) -> Version {
        text.parse().expect("valid semver")
    }

    fn duration_error(text: &str) -> DurationError {
        match parse_duration(text) {
            Err(CoreError::Catalog(CatalogError::Duration { duration })) => duration,
            other => panic!("expected duration error for {text:?}, got {other:?}"),
        }
    }

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration("0").expect("bare zero"), 0);
        assert_eq!(parse_duration("  0  ").expect("trimmed zero"), 0);
        assert_eq!(parse_duration("0s").expect("zero seconds"), 0);
        assert_eq!(parse_duration("10m").expect("minutes"), 600);
        assert_eq!(parse_duration("1h30m").expect("compound"), 5_400);
        assert_eq!(parse_duration("3d").expect("days"), 259_200);
        assert_eq!(parse_duration("1w").expect("weeks"), 604_800);
        assert_eq!(parse_duration("1w2d3h4m5s").expect("all units"), 788_645);
        assert_eq!(parse_duration("30m1h").expect("unordered units"), 5_400);
        assert_eq!(parse_duration("  1h30m  ").expect("trimmed"), 5_400);
        assert_eq!(
            parse_duration("9223372036854775807s").expect("i64 max seconds"),
            i64::MAX
        );
    }

    #[test]
    fn rejects_empty_and_missing_parts() {
        assert_eq!(duration_error(""), DurationError::Empty);
        assert_eq!(duration_error("   "), DurationError::Empty);
        for text in ["10", "s", "1h30", "1h 30m"] {
            assert_eq!(
                duration_error(text),
                DurationError::Invalid {
                    text: text.to_owned(),
                }
            );
        }
    }

    #[test]
    fn rejects_unknown_units() {
        assert_eq!(
            duration_error("1x"),
            DurationError::UnknownUnit {
                unit: 'x',
                text: "1x".to_owned(),
            }
        );
        assert_eq!(
            duration_error(" 1M "),
            DurationError::UnknownUnit {
                unit: 'M',
                text: " 1M ".to_owned(),
            }
        );
    }

    #[test]
    fn rejects_repeated_units() {
        assert_eq!(
            duration_error("1s1s"),
            DurationError::RepeatedUnit {
                unit: 's',
                text: "1s1s".to_owned(),
            }
        );
        assert_eq!(
            duration_error("2h30m1h"),
            DurationError::RepeatedUnit {
                unit: 'h',
                text: "2h30m1h".to_owned(),
            }
        );
    }

    #[test]
    fn rejects_overflowing_durations() {
        for text in [
            "9223372036854775807m",
            "9000000000000000000w",
            "99999999999999999999999999s",
            "9223372036854775807s1m",
        ] {
            assert_eq!(
                duration_error(text),
                DurationError::Overflow {
                    text: text.to_owned(),
                }
            );
        }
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
