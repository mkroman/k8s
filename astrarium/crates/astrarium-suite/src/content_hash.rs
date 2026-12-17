//! Content hash values.

use std::fmt;
use std::str::FromStr;

use serde::de::Error as SerdeError;
use serde::{Deserialize, Deserializer, Serialize};

use crate::ValueError;

/// A content hash, for example a SHA-256 digest.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ContentHash(String);

impl ContentHash {
    /// Creates a content hash.
    ///
    /// # Errors
    ///
    /// Returns [`ValueError`] when the hash is empty or not hexadecimal.
    pub fn new(value: impl Into<String>) -> Result<Self, ValueError> {
        let value: String = value.into();
        if value.is_empty() {
            return Err(ValueError::new("content hash", &value, "must not be empty"));
        }
        if value.len() > 128 {
            return Err(ValueError::new(
                "content hash",
                &value,
                "must be at most 128 bytes",
            ));
        }
        if !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ValueError::new(
                "content hash",
                &value,
                "must contain only hexadecimal digits",
            ));
        }
        Ok(Self(value))
    }

    /// Returns the hash as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for ContentHash {
    type Err = ValueError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl<'de> Deserialize<'de> for ContentHash {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        value.parse::<Self>().map_err(SerdeError::custom)
    }
}

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;

    use super::*;

    /// A one-field TOML table, because a TOML document must be a table.
    #[derive(Debug, Deserialize, Serialize)]
    struct Named<T> {
        name: T,
    }

    /// Round-trips a value through a TOML document.
    fn round_trip_through_toml<T>(value: T) -> T
    where
        T: Serialize + DeserializeOwned,
    {
        let source = toml::to_string(&Named { name: value }).expect("serialize TOML");
        toml::from_str::<Named<T>>(&source)
            .expect("deserialize TOML")
            .name
    }

    /// Asserts a value is rejected on deserialize, using the TOML serializer
    /// so that control characters are escaped instead of being copied from
    /// [`std::fmt::Debug`].
    fn assert_rejected_on_deserialize<T>(kind: &str, input: &str)
    where
        T: DeserializeOwned + fmt::Debug,
    {
        let source = toml::to_string(&Named { name: input }).expect("serialize TOML");
        let error = toml::from_str::<Named<T>>(&source).expect_err("invalid content hash rejected");
        let message = error.to_string();
        assert!(
            message.contains(&format!("invalid {kind} {input:?}")),
            "{message}"
        );
    }

    #[test]
    fn content_hashes_reject_invalid_values_on_deserialize() {
        for input in ["", "not-a-hash", "abcxyz", "a b"] {
            assert_rejected_on_deserialize::<ContentHash>("content hash", input);
        }
        let too_long = "a".repeat(129);
        assert_rejected_on_deserialize::<ContentHash>("content hash", &too_long);
    }

    #[test]
    fn content_hashes_round_trip_through_serde() {
        for input in [
            "abc123",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            let hash =
                round_trip_through_toml(ContentHash::new(input).expect("valid content hash"));
            assert_eq!(hash.as_str(), input);
        }
    }

    #[test]
    fn content_hashes_accept_hexadecimal_values_from_str() {
        for input in [
            "abc123",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "ABCDEF",
        ] {
            let hash: ContentHash = input.parse().expect("parse content hash");
            assert_eq!(hash.as_str(), input);
        }
        let longest = "a".repeat(128);
        assert_eq!(
            longest
                .parse::<ContentHash>()
                .expect("parse value")
                .as_str(),
            longest
        );
    }

    #[test]
    fn content_hashes_reject_invalid_values_from_str() {
        for input in ["", "not-a-hash", "abcxyz", "a b", "-abc"] {
            assert!(input.parse::<ContentHash>().is_err(), "accepted {input:?}");
        }
        let too_long = "a".repeat(129);
        assert!(too_long.parse::<ContentHash>().is_err());
    }
}
