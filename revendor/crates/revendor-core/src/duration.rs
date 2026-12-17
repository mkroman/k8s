//! Duration parsing for catalog settings and component cooldowns.
//!
//! Durations are written as one or more `<digits><unit>` segments with units
//! drawn from `s`, `m`, `h`, `d`, and `w`.

use thiserror::Error;

/// A duration string is not valid.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[must_use]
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

/// Parses a duration such as `0s`, `10m`, `3d`, or `1h30m` into seconds.
///
/// Surrounding whitespace is ignored. Each unit (`s`, `m`, `h`, `d`, `w`) may
/// appear at most once in a compound duration.
///
/// # Errors
///
/// Returns [`DurationError`] when `text` is empty, is missing digits or a
/// unit, uses an unknown unit, repeats a unit, or overflows an `i64` number of
/// seconds.
pub fn parse_duration(text: &str) -> Result<i64, DurationError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(DurationError::Empty);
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
            return Err(DurationError::Invalid {
                text: text.to_owned(),
            });
        }
        let (slot, seconds) = match character {
            's' => (0, 1),
            'm' => (1, 60),
            'h' => (2, 60 * 60),
            'd' => (3, 24 * 60 * 60),
            'w' => (4, 7 * 24 * 60 * 60),
            _ => {
                return Err(DurationError::UnknownUnit {
                    unit: character,
                    text: text.to_owned(),
                });
            }
        };
        if seen_units[slot] {
            return Err(DurationError::RepeatedUnit {
                unit: character,
                text: text.to_owned(),
            });
        }
        seen_units[slot] = true;
        let value: i64 = digits.parse().map_err(|_| DurationError::Overflow {
            text: text.to_owned(),
        })?;
        digits.clear();
        total = value
            .checked_mul(seconds)
            .and_then(|scaled| total.checked_add(scaled))
            .ok_or_else(|| DurationError::Overflow {
                text: text.to_owned(),
            })?;
        unit_seen = true;
    }
    if !digits.is_empty() || !unit_seen {
        return Err(DurationError::Invalid {
            text: text.to_owned(),
        });
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::DurationError;

    fn duration_error(text: &str) -> DurationError {
        match super::parse_duration(text) {
            Err(error) => error,
            Ok(other) => panic!("expected duration error for {text:?}, got {other:?}"),
        }
    }

    #[test]
    fn parses_durations() {
        assert_eq!(super::parse_duration("0").expect("bare zero"), 0);
        assert_eq!(super::parse_duration("  0  ").expect("trimmed zero"), 0);
        assert_eq!(super::parse_duration("0s").expect("zero seconds"), 0);
        assert_eq!(super::parse_duration("10m").expect("minutes"), 600);
        assert_eq!(super::parse_duration("1h30m").expect("compound"), 5_400);
        assert_eq!(super::parse_duration("3d").expect("days"), 259_200);
        assert_eq!(super::parse_duration("1w").expect("weeks"), 604_800);
        assert_eq!(
            super::parse_duration("1w2d3h4m5s").expect("all units"),
            788_645
        );
        assert_eq!(
            super::parse_duration("30m1h").expect("unordered units"),
            5_400
        );
        assert_eq!(super::parse_duration("  1h30m  ").expect("trimmed"), 5_400);
        assert_eq!(
            super::parse_duration("9223372036854775807s").expect("i64 max seconds"),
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
}
