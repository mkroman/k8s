//! Semantic Helm chart versions.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use semver::{Error as SemverError, Version};
use serde::de::Error as SerdeError;
use serde::{Deserialize, Deserializer, Serialize};

/// A semantic Helm chart version.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ChartVersion(Version);

impl ChartVersion {
    /// Creates a chart version from a semantic version.
    #[must_use]
    pub const fn new(version: Version) -> Self {
        Self(version)
    }

    /// Returns the semantic version.
    #[must_use]
    pub const fn version(&self) -> &Version {
        &self.0
    }
}

impl fmt::Display for ChartVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for ChartVersion {
    type Err = SemverError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Version::parse(value).map(Self)
    }
}

impl<'de> Deserialize<'de> for ChartVersion {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        value.parse::<Self>().map_err(SerdeError::custom)
    }
}

impl JsonSchema for ChartVersion {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("ChartVersion")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "format": "semver"})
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

    #[test]
    fn chart_versions_reject_invalid_values_on_deserialize() {
        for input in ["", "1.2", "1.2.3.4", "v1.2.3", "not-a-version"] {
            let source = toml::to_string(&Named { name: input }).expect("serialize TOML");
            let error = toml::from_str::<Named<ChartVersion>>(&source)
                .expect_err("invalid chart version rejected");
            let expected = Version::parse(input)
                .expect_err("fixture version is invalid")
                .to_string();
            let message = error.to_string();
            assert!(message.contains(&expected), "{message}");
        }
    }

    #[test]
    fn chart_versions_round_trip_through_serde() {
        for input in ["0.0.0", "0.1.0", "1.2.3-rc.1"] {
            let version = round_trip_through_toml(ChartVersion::new(
                Version::parse(input).expect("parse chart version"),
            ));
            assert_eq!(version.to_string(), input);
        }
    }
}
