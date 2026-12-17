//! Validated DNS-1123 label names for apps, namespaces, projects and clusters.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as SerdeError;
use serde::{Deserialize, Deserializer, Serialize};

use crate::ValueError;

macro_rules! dns_label {
    ($name:ident, $kind:literal, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Creates a validated name.
            ///
            /// # Errors
            ///
            /// Returns [`ValueError`] when the value is not a DNS-1123 label.
            pub fn new(value: impl Into<String>) -> Result<Self, ValueError> {
                let value: String = value.into();
                if value.is_empty() {
                    return Err(ValueError::new($kind, &value, "must not be empty"));
                }
                if value.len() > 63 {
                    return Err(ValueError::new($kind, &value, "must be at most 63 bytes"));
                }
                if !value.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                }) {
                    return Err(ValueError::new(
                        $kind,
                        &value,
                        "must contain only lowercase ASCII letters, digits and '-'",
                    ));
                }
                if value.starts_with('-') || value.ends_with('-') {
                    return Err(ValueError::new(
                        $kind,
                        &value,
                        "must start and end with a letter or digit",
                    ));
                }
                Ok(Self(value))
            }

            /// Returns the name as a string slice.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = ValueError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::new(value)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let value = String::deserialize(deserializer)?;
                value.parse::<Self>().map_err(SerdeError::custom)
            }
        }

        impl JsonSchema for $name {
            fn schema_name() -> Cow<'static, str> {
                Cow::Borrowed(stringify!($name))
            }

            fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
                json_schema!({
                    "type": "string",
                    "pattern": "^[a-z0-9]([-a-z0-9]*[a-z0-9])?$",
                    "minLength": 1,
                    "maxLength": 63,
                })
            }
        }
    };
}

dns_label!(
    AppName,
    "app name",
    "The name of an Argo CD Application and its Astrarium app entry."
);
dns_label!(
    NamespaceName,
    "namespace name",
    "A Kubernetes namespace name."
);
dns_label!(ProjectName, "project name", "An Argo CD `AppProject` name.");
dns_label!(
    ClusterName,
    "cluster name",
    "The name of an Astrarium kind cluster."
);

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;

    use super::*;

    /// A one-field TOML table, because a TOML document must be a table.
    #[derive(Debug, Deserialize, Serialize)]
    struct Named<T> {
        name: T,
    }

    fn assert_name_rejected<T>(kind: &str, input: &str)
    where
        T: DeserializeOwned + fmt::Debug,
    {
        let source = format!("name = {input:?}");
        let error = toml::from_str::<Named<T>>(&source).expect_err("invalid name rejected");
        let message = error.to_string();
        assert!(
            message.contains(&format!("invalid {kind} {input:?}")),
            "{message}"
        );
    }

    #[test]
    fn dns_names_accept_expected_values() {
        assert_eq!(
            AppName::new("mosquitto").expect("valid app name").as_str(),
            "mosquitto"
        );
        assert_eq!(
            NamespaceName::new("mqtt2prometheus-mqtt-topic")
                .expect("valid namespace name")
                .as_str(),
            "mqtt2prometheus-mqtt-topic"
        );
        assert!(ProjectName::new("node-feature-discovery").is_ok());
    }

    #[test]
    fn dns_names_reject_invalid_values() {
        assert!(AppName::new("").is_err());
        assert!(AppName::new("Upper").is_err());
        assert!(AppName::new("-leading").is_err());
        assert!(AppName::new("trailing-").is_err());
        assert!(AppName::new("under_score").is_err());
        assert!(AppName::new("a".repeat(64)).is_err());
    }

    #[test]
    fn dns_names_reject_invalid_values_on_deserialize() {
        for input in ["", "Upper", "under_score", "-leading", "trailing-"] {
            assert_name_rejected::<AppName>("app name", input);
            assert_name_rejected::<NamespaceName>("namespace name", input);
            assert_name_rejected::<ProjectName>("project name", input);
            assert_name_rejected::<ClusterName>("cluster name", input);
        }
        let too_long = "a".repeat(64);
        assert_name_rejected::<AppName>("app name", &too_long);
    }

    #[test]
    fn dns_names_round_trip_through_serde() {
        fn round_trip<T>(name: T) -> T
        where
            T: Serialize + DeserializeOwned,
        {
            let source = toml::to_string(&Named { name }).expect("serialize TOML");
            toml::from_str::<Named<T>>(&source)
                .expect("deserialize TOML")
                .name
        }

        assert_eq!(
            round_trip(AppName::new("mosquitto").expect("valid app name")).as_str(),
            "mosquitto"
        );
        assert_eq!(
            round_trip(NamespaceName::new("mqtt2prometheus").expect("valid namespace name"))
                .as_str(),
            "mqtt2prometheus"
        );
        assert_eq!(
            round_trip(ProjectName::new("node-feature-discovery").expect("valid project name"))
                .as_str(),
            "node-feature-discovery"
        );
        assert_eq!(
            round_trip(ClusterName::new("astrarium-mosquitto").expect("valid cluster name"))
                .as_str(),
            "astrarium-mosquitto"
        );

        let source = toml::to_string(&Named {
            name: AppName::new("mosquitto").expect("serialize TOML"),
        })
        .expect("serialize TOML");
        assert_eq!(source.trim(), "name = \"mosquitto\"");
    }

    #[test]
    fn cluster_names_accept_kind_cluster_names() {
        assert_eq!(
            ClusterName::new("astrarium")
                .expect("valid cluster name")
                .as_str(),
            "astrarium"
        );
        assert!(ClusterName::new("astrarium-mosquitto").is_ok());
        assert_eq!(
            "astrarium-spegel"
                .parse::<ClusterName>()
                .expect("valid cluster name")
                .to_string(),
            "astrarium-spegel"
        );
    }

    #[test]
    fn cluster_names_reject_invalid_kind_cluster_names() {
        for input in [
            "",
            "Astrarium",
            "astrarium_mosquitto",
            "-astrarium",
            "astrarium-",
            "astrarium mosquitto",
        ] {
            assert!(ClusterName::new(input).is_err(), "accepted {input:?}");
        }
        assert!(ClusterName::new("a".repeat(63)).is_ok());
        assert!(ClusterName::new("a".repeat(64)).is_err());
    }
}
