//! Validated Helm chart repository URLs.

use std::borrow::Cow;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as SerdeError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;
use url::Url;

/// An error while constructing a [`HelmRepositoryUrl`].
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("invalid Helm repository URL: {message}")]
pub struct HelmRepositoryUrlError {
    message: String,
}

impl HelmRepositoryUrlError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// A validated Helm chart repository URL.
///
/// The configured string is preserved by [`HelmRepositoryUrl::as_str`],
/// [`Display`](fmt::Display), serialization and Helm command arguments, while a
/// canonical [`Url`] is parsed once for validation, equality and hashing. Two
/// values with equivalent canonical URLs (for example
/// `https://charts.example.test` and `https://charts.example.test/`) compare
/// equal and hash identically even when their preserved strings differ.
///
/// [`Debug`](fmt::Debug) and [`HelmRepositoryUrl::redacted`] strip userinfo,
/// query and fragment so logs and errors never expose URL credentials or
/// tokens. Construction errors never echo the rejected value. Use
/// [`HelmRepositoryUrl::redacted`] in log and error formatting; only command
/// arguments and serialization should use the raw configured value.
#[derive(Clone)]
pub struct HelmRepositoryUrl {
    raw: String,
    url: Url,
}

impl HelmRepositoryUrl {
    /// Parses and validates a Helm repository URL.
    ///
    /// Supported schemes are `http`, `https` and `oci`, and the URL must have a
    /// host. Empty values, values containing whitespace and invalid URLs are
    /// rejected. Error messages never echo the rejected value, so URL
    /// credentials are not leaked.
    ///
    /// # Errors
    ///
    /// Returns [`HelmRepositoryUrlError`] when the value is not a valid Helm
    /// repository URL.
    pub fn new(value: impl Into<String>) -> Result<Self, HelmRepositoryUrlError> {
        let raw: String = value.into();
        if raw.is_empty() {
            return Err(HelmRepositoryUrlError::new(
                "value is not a URL: must not be empty",
            ));
        }
        if raw.chars().any(char::is_whitespace) {
            return Err(HelmRepositoryUrlError::new(
                "value is not a URL: must not contain whitespace",
            ));
        }
        let url = Url::parse(&raw)
            .map_err(|error| HelmRepositoryUrlError::new(format!("value is not a URL: {error}")))?;
        if !matches!(url.scheme(), "http" | "https" | "oci") || url.host_str().is_none() {
            return Err(HelmRepositoryUrlError::new(
                "must be an http(s) or oci URL with a host",
            ));
        }
        Ok(Self { raw, url })
    }

    /// Returns the configured URL string as it appeared in configuration.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Returns the canonical parsed URL.
    #[must_use]
    pub const fn as_url(&self) -> &Url {
        &self.url
    }

    /// Returns a canonical redacted URL suitable for logs and errors.
    ///
    /// Userinfo, query parameters and fragments are removed.
    #[must_use]
    pub fn redacted(&self) -> String {
        let mut redacted = self.url.clone();
        let _ = redacted.set_username("");
        let _ = redacted.set_password(None);
        redacted.set_query(None);
        redacted.set_fragment(None);
        redacted.to_string()
    }
}

impl fmt::Debug for HelmRepositoryUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HelmRepositoryUrl")
            .field("url", &self.redacted())
            .finish()
    }
}

impl fmt::Display for HelmRepositoryUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.raw)
    }
}

impl PartialEq for HelmRepositoryUrl {
    fn eq(&self, other: &Self) -> bool {
        self.url == other.url
    }
}

impl Eq for HelmRepositoryUrl {}

impl Hash for HelmRepositoryUrl {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.url.as_str().hash(state);
    }
}

impl FromStr for HelmRepositoryUrl {
    type Err = HelmRepositoryUrlError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl TryFrom<String> for HelmRepositoryUrl {
    type Error = HelmRepositoryUrlError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<&str> for HelmRepositoryUrl {
    type Error = HelmRepositoryUrlError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl Serialize for HelmRepositoryUrl {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.raw)
    }
}

impl<'de> Deserialize<'de> for HelmRepositoryUrl {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        value.parse::<Self>().map_err(SerdeError::custom)
    }
}

impl JsonSchema for HelmRepositoryUrl {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("HelmRepositoryUrl")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "format": "uri",
        })
    }
}

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;

    use super::*;

    #[derive(Debug, Deserialize, Serialize)]
    struct Named<T> {
        url: T,
    }

    fn round_trip_through_toml<T>(value: T) -> T
    where
        T: Serialize + DeserializeOwned,
    {
        let source = toml::to_string(&Named { url: value }).expect("serialize TOML");
        toml::from_str::<Named<T>>(&source)
            .expect("deserialize TOML")
            .url
    }

    #[test]
    fn accepts_supported_schemes_and_preserves_raw_text() {
        for raw in [
            "http://charts.example.test",
            "https://charts.example.test/path",
            "oci://registry.example.test/charts",
        ] {
            let url = HelmRepositoryUrl::new(raw).expect("valid repository URL");
            assert_eq!(url.as_str(), raw);
            assert_eq!(url.to_string(), raw);
            assert!(url.as_url().host_str().is_some());
            let parsed: HelmRepositoryUrl = raw.parse().expect("FromStr");
            assert_eq!(parsed, url);
            let try_from_string =
                HelmRepositoryUrl::try_from(raw.to_owned()).expect("TryFrom<String>");
            assert_eq!(try_from_string, url);
            let try_from_str = HelmRepositoryUrl::try_from(raw).expect("TryFrom<&str>");
            assert_eq!(try_from_str, url);
        }
    }

    #[test]
    fn rejects_invalid_urls_without_echoing_secrets() {
        for (input, reason) in [
            ("", "must not be empty"),
            (" https://charts.example.test", "whitespace"),
            ("https://charts.example.test ", "whitespace"),
            ("https://charts.test/a b", "whitespace"),
            ("not a url", "not a URL"),
            ("charts.example.test/foo", "not a URL"),
            ("/relative/charts", "not a URL"),
            ("https://", "not a URL"),
            ("ftp://example.test/charts", "http(s) or oci"),
            ("oci:charts", "http(s) or oci"),
            ("oci:/no-host", "http(s) or oci"),
        ] {
            let error = HelmRepositoryUrl::new(input).expect_err("invalid URL");
            let message = error.to_string();
            assert!(message.contains(reason), "{input:?}: {message}");
            assert!(
                input.is_empty() || !message.contains(input),
                "{input:?}: {message}"
            );
        }
        let error = HelmRepositoryUrl::new("ftp://user:secret@example.test/charts")
            .expect_err("invalid scheme");
        let message = error.to_string();
        assert!(!message.contains("user"), "{message}");
        assert!(!message.contains("secret"), "{message}");
        assert!(!message.contains("example.test"), "{message}");
    }

    #[test]
    fn equality_and_hashing_use_the_canonical_url() {
        let without_slash = HelmRepositoryUrl::new("https://charts.example.test").expect("url");
        let with_slash = HelmRepositoryUrl::new("https://charts.example.test/").expect("url");
        assert_eq!(without_slash, with_slash);
        assert_ne!(without_slash.as_str(), with_slash.as_str());
        let mut set = std::collections::HashSet::new();
        set.insert(without_slash);
        assert!(set.contains(&with_slash));
    }

    #[test]
    fn serializes_raw_values_and_round_trips_through_serde() {
        let url = HelmRepositoryUrl::new("https://charts.example.test").expect("url");
        let serialized = toml::to_string(&Named { url: &url }).expect("serialize");
        assert!(
            serialized.contains("url = \"https://charts.example.test\""),
            "{serialized}"
        );
        let parsed = round_trip_through_toml(url.clone());
        assert_eq!(parsed, url);
        assert_eq!(parsed.as_str(), url.as_str());

        let rejected =
            toml::from_str::<Named<HelmRepositoryUrl>>("url = \"ftp://charts.example.test\"")
                .expect_err("invalid scheme rejected");
        assert!(
            rejected.to_string().contains("http(s) or oci"),
            "{rejected}"
        );
    }

    #[test]
    fn debug_and_redacted_hide_credentials_while_raw_accessors_preserve_them() {
        let raw = "https://user:secret@charts.example.test/team/charts?token=abc#frag";
        let url = HelmRepositoryUrl::new(raw).expect("valid repository URL");
        assert_eq!(url.as_str(), raw);
        assert_eq!(url.to_string(), raw);
        assert_eq!(
            serde_json::to_string(&url).expect("serialize JSON"),
            serde_json::to_string(raw).expect("serialize JSON")
        );
        assert_eq!(url.redacted(), "https://charts.example.test/team/charts");
        let debug = format!("{url:?}");
        assert!(
            debug.contains("https://charts.example.test/team/charts"),
            "{debug}"
        );
        for secret in ["user", "secret", "token", "abc", "frag"] {
            assert!(!debug.contains(secret), "{debug}");
        }
    }

    #[test]
    fn schema_is_a_uri_string() {
        let mut generator = schemars::generate::SchemaSettings::draft2020_12().into_generator();
        let schema = generator.root_schema_for::<HelmRepositoryUrl>().to_value();
        assert_eq!(schema["type"], "string");
        assert_eq!(schema["format"], "uri");
    }
}
