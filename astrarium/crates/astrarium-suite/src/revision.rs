//! Git revision values.

use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize};

use crate::ValueError;

/// A Git revision: a commit ID, branch, tag or other revision expression.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct Revision(String);

impl Revision {
    /// Creates a revision.
    ///
    /// # Errors
    ///
    /// Returns [`ValueError`] when the revision is empty or contains whitespace
    /// or control characters.
    pub fn new(value: impl Into<String>) -> Result<Self, ValueError> {
        let value = value.into();
        if value.is_empty() {
            return Err(ValueError::new("revision", &value, "must not be empty"));
        }
        if value.len() > 1024 {
            return Err(ValueError::new(
                "revision",
                &value,
                "must be at most 1024 bytes",
            ));
        }
        if value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(ValueError::new(
                "revision",
                &value,
                "must not contain whitespace or control characters",
            ));
        }
        Ok(Self(value))
    }

    /// Returns the revision as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for Revision {
    type Err = ValueError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl<'de> Deserialize<'de> for Revision {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for Revision {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Revision".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "minLength": 1, "maxLength": 1024})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-field TOML table, because a TOML document must be a table.
    #[derive(Debug, Deserialize, Serialize)]
    struct Named<T> {
        name: T,
    }

    /// Round-trips a value through a TOML document.
    fn round_trip_through_toml<T>(value: T) -> T
    where
        T: Serialize + serde::de::DeserializeOwned,
    {
        let source = toml::to_string(&Named { name: value }).unwrap();
        toml::from_str::<Named<T>>(&source).unwrap().name
    }

    /// Asserts a value is rejected on deserialize, using the TOML serializer
    /// so that control characters are escaped instead of being copied from
    /// [`std::fmt::Debug`].
    fn assert_rejected_on_deserialize<T>(kind: &str, input: &str)
    where
        T: serde::de::DeserializeOwned + fmt::Debug,
    {
        let source = toml::to_string(&Named { name: input }).unwrap();
        let error = toml::from_str::<Named<T>>(&source).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains(&format!("invalid {kind} {input:?}")),
            "{message}"
        );
    }

    #[test]
    fn revisions_reject_invalid_values_on_deserialize() {
        for input in ["", "HEAD branch", "feature\tbranch", "a\u{7}b"] {
            assert_rejected_on_deserialize::<Revision>("revision", input);
        }
        let too_long = "a".repeat(1025);
        assert_rejected_on_deserialize::<Revision>("revision", &too_long);
    }

    #[test]
    fn revisions_round_trip_through_serde() {
        for input in [
            "HEAD",
            "refs/heads/main",
            "0123456789abcdef0123456789abcdef01234567",
        ] {
            let revision = round_trip_through_toml(Revision::new(input).unwrap());
            assert_eq!(revision.as_str(), input);
        }
    }
}
