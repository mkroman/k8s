//! Credentials for registry mirror requests and host-side image pulls.
//!
//! Credentials come from either an explicit plain Docker `config.json`
//! (`ASTRARIUM_REGISTRY_AUTH_FILE`) or the same
//! `ASTRARIUM_REGISTRY_USER`/`ASTRARIUM_REGISTRY_PASSWORD` pair that generates
//! the node auth file. Secrets never appear in debug output or error messages.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use serde_json::Value;
use url::Url;

use super::auth::{AUTH_FILE_ENV, AUTH_PASSWORD_ENV, AUTH_USER_ENV};
use crate::cluster::ClusterError;

/// One registry username and password.
#[derive(Clone, PartialEq, Eq)]
pub struct RegistryAuth {
    username: String,
    password: String,
}

impl fmt::Debug for RegistryAuth {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RegistryAuth")
            .field("username", &"<redacted>")
            .field("password", &"<redacted>")
            .finish()
    }
}

impl RegistryAuth {
    /// Creates credentials from a username and password.
    #[must_use]
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
        }
    }

    /// Returns the username.
    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }

    /// Returns the password.
    #[must_use]
    pub fn password(&self) -> &str {
        &self.password
    }

    /// Returns the HTTP Basic `Authorization` header value.
    #[must_use]
    pub fn basic_authorization(&self) -> String {
        format!(
            "Basic {}",
            STANDARD.encode(format!("{}:{}", self.username, self.password))
        )
    }
}

/// A set of registry credentials keyed by registry host.
///
/// A default entry is used when the credentials came from the username and
/// password environment variables. An explicit auth file keeps its per-host
/// entries and matches both `host` and `host:port`.
#[derive(Clone, Debug, Default)]
pub struct RegistryCredentials {
    default: Option<RegistryAuth>,
    hosts: BTreeMap<String, RegistryAuth>,
}

impl RegistryCredentials {
    /// Creates credentials with a single default entry.
    #[must_use]
    pub fn from_user_password(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            default: Some(RegistryAuth::new(username, password)),
            hosts: BTreeMap::new(),
        }
    }

    /// Loads credentials from the environment.
    ///
    /// `ASTRARIUM_REGISTRY_AUTH_FILE` takes precedence over
    /// `ASTRARIUM_REGISTRY_USER`/`ASTRARIUM_REGISTRY_PASSWORD`; when neither is
    /// configured the result is empty and requests are anonymous.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError::Registry`] when only one of the username and
    /// password variables is set or the auth file cannot be read or parsed.
    pub fn from_env() -> Result<Self, ClusterError> {
        let auth_file = std::env::var_os(AUTH_FILE_ENV)
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from);
        let username = std::env::var(AUTH_USER_ENV)
            .ok()
            .filter(|value| !value.is_empty());
        let password = std::env::var(AUTH_PASSWORD_ENV)
            .ok()
            .filter(|value| !value.is_empty());
        Self::from_sources(
            auth_file.as_deref(),
            username.as_deref(),
            password.as_deref(),
        )
    }

    /// Loads credentials from a plain Docker `config.json` file.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError::Registry`] when the file cannot be read, is not
    /// a Docker config with an `auths` mapping, or contains an invalid `auth`
    /// entry.
    pub fn from_auth_file(path: &Path) -> Result<Self, ClusterError> {
        let contents =
            std::fs::read_to_string(path).map_err(|source| ClusterError::io(path, source))?;
        let document: Value = serde_json::from_str(&contents).map_err(|error| {
            ClusterError::Registry(format!(
                "failed to parse registry auth file {}: {error}",
                path.display()
            ))
        })?;
        let auths = document
            .get("auths")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                ClusterError::Registry(format!(
                    "registry auth file {} is missing an `auths` mapping",
                    path.display()
                ))
            })?;

        let mut hosts = BTreeMap::new();
        for (raw_host, entry) in auths {
            let Some(entry) = entry.as_object() else {
                continue;
            };
            let credential = if let Some(encoded) = entry
                .get("auth")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                let bytes = STANDARD
                    .decode(encoded)
                    .or_else(|_| STANDARD_NO_PAD.decode(encoded))
                    .map_err(|_| {
                        ClusterError::Registry(format!(
                            "registry auth file {} has an invalid base64 `auth` entry for {raw_host:?}",
                            path.display()
                        ))
                    })?;
                let decoded = String::from_utf8(bytes).map_err(|_| {
                    ClusterError::Registry(format!(
                        "registry auth file {} has a non-UTF-8 `auth` entry for {raw_host:?}",
                        path.display()
                    ))
                })?;
                let (username, password) = decoded.split_once(':').ok_or_else(|| {
                    ClusterError::Registry(format!(
                        "registry auth file {} has a malformed `auth` entry for {raw_host:?}",
                        path.display()
                    ))
                })?;
                RegistryAuth::new(username, password)
            } else if let (Some(username), Some(password)) = (
                entry.get("username").and_then(Value::as_str),
                entry.get("password").and_then(Value::as_str),
            ) {
                RegistryAuth::new(username, password)
            } else {
                continue;
            };
            hosts.insert(normalize_host(raw_host), credential);
        }
        Ok(Self {
            default: None,
            hosts,
        })
    }

    fn from_sources(
        auth_file: Option<&Path>,
        username: Option<&str>,
        password: Option<&str>,
    ) -> Result<Self, ClusterError> {
        if let Some(path) = auth_file {
            return Self::from_auth_file(path);
        }
        match (username, password) {
            (Some(username), Some(password)) => Ok(Self::from_user_password(username, password)),
            (None, None) => Ok(Self::default()),
            _ => Err(ClusterError::Registry(format!(
                "{AUTH_USER_ENV} and {AUTH_PASSWORD_ENV} must be set together"
            ))),
        }
    }

    /// Returns the credentials for a registry host, if any.
    #[must_use]
    pub fn for_host(&self, host: &str) -> Option<&RegistryAuth> {
        let normalized = normalize_host(host);
        if let Some(credential) = self.hosts.get(&normalized) {
            return Some(credential);
        }
        if matches!(
            normalized.as_str(),
            "docker.io" | "registry-1.docker.io" | "index.docker.io"
        ) {
            for alias in ["docker.io", "registry-1.docker.io", "index.docker.io"] {
                if let Some(credential) = self.hosts.get(alias) {
                    return Some(credential);
                }
            }
        }
        self.default.as_ref()
    }

    /// Returns the credentials for a registry endpoint URL, if any.
    #[must_use]
    pub fn for_url(&self, url: &Url) -> Option<&RegistryAuth> {
        let host = url.host_str()?;
        if let Some(port) = url.port()
            && let Some(credential) = self.hosts.get(&normalize_host(&format!("{host}:{port}")))
        {
            return Some(credential);
        }
        self.for_host(host)
    }
}

fn normalize_host(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains("://")
        && let Ok(url) = Url::parse(trimmed)
    {
        let Some(host) = url.host_str() else {
            return trimmed.to_ascii_lowercase();
        };
        return url.port().map_or_else(
            || host.to_ascii_lowercase(),
            |port| format!("{host}:{port}").to_ascii_lowercase(),
        );
    }
    trimmed
        .split('/')
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use base64::engine::general_purpose::STANDARD;

    use super::*;

    fn write_auth_file(contents: &Value) -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("config.json");
        fs::write(&path, serde_json::to_vec(contents).expect("json")).expect("auth file");
        (directory, path)
    }

    #[test]
    fn env_style_credentials_apply_to_any_host() {
        let credentials = RegistryCredentials::from_user_password("user", "secret");
        let auth = credentials.for_host("registry.example.com").expect("auth");
        assert_eq!(auth.username(), "user");
        assert_eq!(auth.password(), "secret");
        assert_eq!(
            auth.basic_authorization(),
            format!("Basic {}", STANDARD.encode("user:secret"))
        );
        let debug = format!("{credentials:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("secret"));
    }

    #[test]
    fn auth_file_matches_hosts_and_ports() {
        let (_directory, path) = write_auth_file(&serde_json::json!({
            "auths": {
                "https://registry.example.com/v1/": {
                    "auth": STANDARD.encode("fileuser:filepassword")
                },
                "192.0.2.10:5000": {
                    "username": "portuser",
                    "password": "portpassword"
                }
            }
        }));
        let credentials = RegistryCredentials::from_auth_file(&path).expect("credentials");

        let host = credentials
            .for_host("registry.example.com")
            .expect("host credentials");
        assert_eq!(host.username(), "fileuser");
        assert_eq!(host.password(), "filepassword");

        let url = Url::parse("http://192.0.2.10:5000/v2/docker.io").expect("url");
        let endpoint = credentials.for_url(&url).expect("url credentials");
        assert_eq!(endpoint.username(), "portuser");
        assert_eq!(endpoint.password(), "portpassword");

        let missing = Url::parse("https://other.example.com/v2").expect("url");
        assert!(credentials.for_url(&missing).is_none());
    }

    #[test]
    fn docker_hub_aliases_share_credentials() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("config.json");
        fs::write(
            &path,
            serde_json::json!({
                "auths": {"docker.io": {"auth": STANDARD.encode("hubuser:hubpass")}}
            })
            .to_string(),
        )
        .expect("auth file");
        let credentials = RegistryCredentials::from_auth_file(&path).expect("credentials");
        assert_eq!(
            credentials
                .for_host("registry-1.docker.io")
                .expect("alias")
                .username(),
            "hubuser"
        );
    }

    #[test]
    fn malformed_auth_files_are_rejected_without_secrets() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("config.json");
        fs::write(&path, "not json").expect("auth file");
        let error = RegistryCredentials::from_auth_file(&path).expect_err("invalid");
        assert!(matches!(error, ClusterError::Registry(_)));

        fs::write(
            &path,
            serde_json::json!({"auths": {"registry.example.com": {"auth": "%%%"}}}).to_string(),
        )
        .expect("auth file");
        let error = RegistryCredentials::from_auth_file(&path).expect_err("invalid base64");
        let message = error.to_string();
        assert!(message.contains("invalid base64"), "{message}");
    }

    #[test]
    fn only_one_username_variable_is_rejected() {
        let error = RegistryCredentials::from_sources(None, Some("user"), None)
            .expect_err("missing password");
        assert!(matches!(error, ClusterError::Registry(_)));
        assert!(error.to_string().contains("must be set together"));
    }
}
