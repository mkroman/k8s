//! Human-readable duration values.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as SerdeError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ValueError;

/// A human-readable duration such as `10m`, `30s` or `1h30m`.
///
/// The manifest uses this type for timeouts. It serializes to a compact string
/// and rejects ambiguous or negative values at parse time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HumanDuration(Duration);

impl HumanDuration {
    /// Creates a duration from [`Duration`].
    #[must_use]
    pub const fn new(duration: Duration) -> Self {
        Self(duration)
    }

    /// Returns the wrapped [`Duration`].
    #[must_use]
    pub const fn get(self) -> Duration {
        self.0
    }

    /// Returns the duration in whole seconds.
    #[must_use]
    pub const fn as_secs(self) -> u64 {
        self.0.as_secs()
    }
}

impl From<Duration> for HumanDuration {
    fn from(duration: Duration) -> Self {
        Self::new(duration)
    }
}

impl From<HumanDuration> for Duration {
    fn from(duration: HumanDuration) -> Self {
        duration.get()
    }
}

impl fmt::Display for HumanDuration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.0.as_secs();
        let nanos = self.0.subsec_nanos();

        if nanos != 0 {
            return write!(formatter, "{seconds}.{nanos:09}s");
        }
        if seconds == 0 {
            return formatter.write_str("0s");
        }
        if seconds.is_multiple_of(86_400) {
            return write!(formatter, "{}d", seconds / 86_400);
        }
        if seconds.is_multiple_of(3600) {
            return write!(formatter, "{}h", seconds / 3600);
        }
        if seconds.is_multiple_of(60) {
            return write!(formatter, "{}m", seconds / 60);
        }
        write!(formatter, "{seconds}s")
    }
}

impl FromStr for HumanDuration {
    type Err = ValueError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.is_empty() {
            return Err(ValueError::new("duration", value, "must not be empty"));
        }

        let mut total = Duration::ZERO;
        let mut index = 0;
        let bytes = value.as_bytes();
        let mut parsed_any = false;

        while index < bytes.len() {
            let number_start = index;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
            if number_start == index {
                return Err(ValueError::new(
                    "duration",
                    value,
                    "expected a number followed by ms, s, m, h or d",
                ));
            }
            let number: u64 = value[number_start..index]
                .parse()
                .map_err(|_| ValueError::new("duration", value, "number is out of range"))?;

            let unit_start = index;
            while index < bytes.len() && bytes[index].is_ascii_alphabetic() {
                index += 1;
            }
            let unit = &value[unit_start..index];
            let multiplier = match unit {
                "ms" => {
                    total = total
                        .checked_add(Duration::from_millis(number))
                        .ok_or_else(|| {
                            ValueError::new("duration", value, "duration is out of range")
                        })?;
                    parsed_any = true;
                    continue;
                }
                "s" => 1,
                "m" => 60,
                "h" => 60 * 60,
                "d" => 24 * 60 * 60,
                _ => {
                    return Err(ValueError::new(
                        "duration",
                        value,
                        "unknown unit; use ms, s, m, h or d",
                    ));
                }
            };

            let seconds = number
                .checked_mul(multiplier)
                .ok_or_else(|| ValueError::new("duration", value, "duration is out of range"))?;
            total = total
                .checked_add(Duration::from_secs(seconds))
                .ok_or_else(|| ValueError::new("duration", value, "duration is out of range"))?;
            parsed_any = true;
        }

        if !parsed_any {
            return Err(ValueError::new("duration", value, "must not be empty"));
        }
        Ok(Self(total))
    }
}

impl Serialize for HumanDuration {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for HumanDuration {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        value.parse::<Self>().map_err(SerdeError::custom)
    }
}

impl JsonSchema for HumanDuration {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("HumanDuration")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^([0-9]+(ms|s|m|h|d))+$",
            "examples": ["30s", "10m", "1h30m"],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_round_trip_common_forms() {
        for (input, expected_seconds) in [("30s", 30), ("10m", 600), ("1h", 3600), ("2d", 172_800)]
        {
            let duration: HumanDuration = input.parse().expect("parse duration");
            assert_eq!(duration.as_secs(), expected_seconds);
            assert_eq!(duration.to_string(), input);
        }
        let combined: HumanDuration = "1h30m".parse().expect("parse combined duration");
        assert_eq!(combined.as_secs(), 5400);
        assert_eq!(combined.to_string(), "90m");
    }

    #[test]
    fn durations_reject_invalid_forms() {
        for input in ["", "10", "10x", "-1s", "1.5h", "s"] {
            assert!(input.parse::<HumanDuration>().is_err(), "{input}");
        }
    }
}
