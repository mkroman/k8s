//! OCI repository references, content digests, and client result types.

use std::fmt::{Display, Formatter, Result as FmtResult};
use std::str::FromStr;

use sha2::Sha256;

use crate::error::{self, RegistryError, Result};

/// Canonical registry host used for Docker Hub API requests.
const DOCKER_HUB_REGISTRY: &str = "registry-1.docker.io";

/// Hostnames that refer to Docker Hub and canonicalize to its API endpoint.
const DOCKER_HUB_ALIASES: &[&str] = &["docker.io", "index.docker.io", "registry-1.docker.io"];

/// A canonical OCI registry host and repository path.
///
/// Input mirrors OCI image references without a tag or digest:
/// `registry/repository`, with Docker Hub implied when the first path
/// component is not a registry host (no `.`, `:` or `localhost`). The default
/// HTTPS port `:443` is dropped from every registry host before normalization.
/// Docker Hub aliases `docker.io`, `index.docker.io` and
/// `registry-1.docker.io` (with or without `:443`) canonicalize to
/// `registry-1.docker.io`, and a single-component Docker Hub repository gains
/// the `library/` namespace (`nginx`, `docker.io:443/nginx`, and
/// `docker.io/library/nginx` all become `registry-1.docker.io/library/nginx`).
///
/// Inputs with a URL scheme such as `http://` are rejected because registry
/// endpoints are always constructed over HTTPS; tests can point a
/// [`RegistryClient`](crate::RegistryClient) at a loopback HTTP server with
/// [`RegistryClient::try_new_with_base_url`](crate::RegistryClient::try_new_with_base_url).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RegistryRepository {
    registry: String,
    repository: String,
}

impl RegistryRepository {
    /// Parses an OCI repository reference.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when the input is empty, has surrounding
    /// whitespace or control characters, includes a scheme, credentials,
    /// query, fragment, tag or digest, or contains an invalid registry or
    /// repository path.
    pub fn parse(input: &str) -> Result<Self> {
        if input.is_empty() {
            return Err(invalid_repository(input, "repository reference is empty"));
        }
        if input.trim() != input {
            return Err(invalid_repository(
                input,
                "repository reference has surrounding whitespace",
            ));
        }
        if input.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(invalid_repository(
                input,
                "repository reference contains whitespace or control characters",
            ));
        }
        if let Some((scheme, _)) = input.split_once("://") {
            if scheme.eq_ignore_ascii_case("http") {
                return Err(RegistryError::InsecureRegistry {
                    registry: error::sanitize_url(input),
                });
            }
            return Err(invalid_repository(
                input,
                "expected registry/repository without a URL scheme",
            ));
        }
        if input.contains(['?', '#', '@', '\\']) {
            return Err(invalid_repository(
                input,
                "repository reference must not contain credentials, query strings or fragments",
            ));
        }

        let first = input.split('/').next().unwrap_or_default();
        if is_registry_component(first) {
            let Some((registry, repository)) = input.split_once('/') else {
                return Err(invalid_repository(
                    input,
                    "registry host must be followed by a repository path",
                ));
            };
            Self::try_new(registry, repository)
        } else {
            Self::try_new(DOCKER_HUB_REGISTRY, input)
        }
    }

    /// Builds a repository from an explicit registry host and repository path.
    ///
    /// The registry must be a bare host with an optional port, without a
    /// scheme. Docker Hub aliases and the `library/` namespace are normalized
    /// in the same way as [`RegistryRepository::parse`].
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when either component is invalid.
    pub fn try_new(registry: &str, repository: &str) -> Result<Self> {
        let (canonical_registry, docker_hub) = canonical_registry(registry)?;
        let canonical_repository = normalize_repository(repository, docker_hub)?;
        Ok(Self {
            registry: canonical_registry,
            repository: canonical_repository,
        })
    }

    /// Returns the canonical registry host, with a non-default port when set.
    #[must_use]
    pub fn registry(&self) -> &str {
        &self.registry
    }

    /// Returns the normalized repository path, including `library/` on Docker
    /// Hub when applicable.
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }
}

impl FromStr for RegistryRepository {
    type Err = RegistryError;

    fn from_str(value: &str) -> Result<Self> {
        Self::parse(value)
    }
}

impl Display for RegistryRepository {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        write!(formatter, "{}/{}", self.registry, self.repository)
    }
}

/// Returns whether a path component identifies an explicit registry host.
#[must_use]
fn is_registry_component(component: &str) -> bool {
    component.eq_ignore_ascii_case("localhost")
        || component.contains('.')
        || component.contains(':')
}

/// Validates and canonicalizes a registry host.
fn canonical_registry(registry: &str) -> Result<(String, bool)> {
    if registry.is_empty() {
        return Err(invalid_repository(registry, "registry host is empty"));
    }
    if registry
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid_repository(
            registry,
            "registry host contains whitespace or control characters",
        ));
    }
    if registry.contains(['/', '?', '#', '@', '\\']) {
        return Err(invalid_repository(
            registry,
            "registry host contains invalid characters",
        ));
    }

    let (host_raw, port) = parse_host_port(registry)?;
    if host_raw.is_empty() || host_raw.len() > 253 {
        return Err(invalid_repository(
            registry,
            "registry host must be between 1 and 253 characters",
        ));
    }
    let host = host_raw.to_ascii_lowercase();
    if host.starts_with('.') || host.ends_with('.') {
        return Err(invalid_repository(
            registry,
            "registry host must not start or end with a dot",
        ));
    }
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(invalid_repository(
                registry,
                "registry host contains an invalid hostname label",
            ));
        }
    }

    if is_docker_hub_host(&host) && matches!(port, None | Some(443)) {
        return Ok((DOCKER_HUB_REGISTRY.to_owned(), true));
    }
    let canonical = match port {
        None | Some(443) => host,
        Some(port) => format!("{host}:{port}"),
    };
    Ok((canonical, false))
}

/// Splits a registry host into its hostname and optional port.
fn parse_host_port(registry: &str) -> Result<(&str, Option<u16>)> {
    let Some((host, port_raw)) = registry.rsplit_once(':') else {
        return Ok((registry, None));
    };
    if host.is_empty() || host.contains(':') {
        return Err(invalid_repository(
            registry,
            "registry host has an invalid port or unsupported IPv6 form",
        ));
    }
    if port_raw.is_empty() || !port_raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid_repository(
            registry,
            "registry port must be a number",
        ));
    }
    let port: u16 = port_raw
        .parse()
        .map_err(|_| invalid_repository(registry, "registry port is out of range"))?;
    if port == 0 {
        return Err(invalid_repository(
            registry,
            "registry port must be nonzero",
        ));
    }
    Ok((host, Some(port)))
}

/// Returns whether `host` is one of the Docker Hub aliases.
#[must_use]
fn is_docker_hub_host(host: &str) -> bool {
    DOCKER_HUB_ALIASES
        .iter()
        .any(|alias| host.eq_ignore_ascii_case(alias))
}

/// Validates and normalizes a repository path.
fn normalize_repository(repository: &str, docker_hub: bool) -> Result<String> {
    if repository.is_empty() {
        return Err(invalid_repository(repository, "repository path is empty"));
    }
    if repository
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid_repository(
            repository,
            "repository path contains whitespace or control characters",
        ));
    }
    if repository.contains(['?', '#', '@', '\\', ':']) {
        return Err(invalid_repository(
            repository,
            "repository path must not contain tags, digests, query strings or credentials",
        ));
    }
    if repository.starts_with('/') || repository.ends_with('/') || repository.contains("//") {
        return Err(invalid_repository(
            repository,
            "repository path contains an empty component",
        ));
    }
    for component in repository.split('/') {
        if component.is_empty() {
            return Err(invalid_repository(
                repository,
                "repository path contains an empty component",
            ));
        }
        let bytes = component.as_bytes();
        let first = bytes.first().copied().unwrap_or_default();
        let last = bytes.last().copied().unwrap_or_default();
        if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
            return Err(invalid_repository(
                repository,
                "repository path components must start with a lowercase letter or digit",
            ));
        }
        if !last.is_ascii_lowercase() && !last.is_ascii_digit() {
            return Err(invalid_repository(
                repository,
                "repository path components must end with a lowercase letter or digit",
            ));
        }
        if !bytes.iter().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        }) {
            return Err(invalid_repository(
                repository,
                "repository path components may only contain lowercase letters, digits, '.', '_' and '-'",
            ));
        }
    }

    if docker_hub && !repository.contains('/') {
        Ok(format!("library/{repository}"))
    } else {
        Ok(repository.to_owned())
    }
}

/// Builds a sanitized invalid-repository error.
fn invalid_repository(input: &str, reason: &str) -> RegistryError {
    RegistryError::InvalidRepository {
        input: error::sanitize_url(input),
        reason: reason.to_owned(),
    }
}

/// A validated `sha256:<64 lowercase hex>` content digest.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OciDigest(String);

impl OciDigest {
    /// Parses a `sha256:<64 lowercase hex>` digest.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidDigest`] when `value` has another
    /// algorithm, uppercase hex, or an incorrect length.
    pub fn parse(value: &str) -> Result<Self> {
        let Some(hex) = value.strip_prefix("sha256:") else {
            return Err(invalid_digest(value));
        };
        if hex.len() != 64
            || !hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        {
            return Err(invalid_digest(value));
        }
        Ok(Self(value.to_owned()))
    }

    /// Computes the SHA-256 digest of `bytes`.
    #[must_use]
    pub fn sha256(bytes: &[u8]) -> Self {
        use std::fmt::Write as _;

        use sha2::Digest as _;

        let hash = Sha256::digest(bytes);
        let mut value = String::with_capacity("sha256:".len() + 64);
        value.push_str("sha256:");
        for byte in hash {
            let _ = write!(value, "{byte:02x}");
        }
        Self(value)
    }

    /// Returns the canonical `sha256:<hex>` form.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for OciDigest {
    type Err = RegistryError;

    fn from_str(value: &str) -> Result<Self> {
        Self::parse(value)
    }
}

impl Display for OciDigest {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        formatter.write_str(&self.0)
    }
}

/// The immutable manifest a tag or digest resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedManifest {
    /// SHA-256 digest computed from the manifest body and checked against the
    /// `Docker-Content-Digest` header and any requested digest.
    pub digest: OciDigest,
    /// Manifest media type from the body's `mediaType` when present, falling
    /// back to the response `Content-Type` essence.
    pub media_type: Option<String>,
    /// Manifest body size in bytes.
    pub size: u64,
}

/// A page-capped listing of repository tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagList {
    /// Tags in the order returned by the registry, across the fetched pages.
    pub tags: Vec<String>,
    /// Whether the registry indicated the last page. `false` means more pages
    /// existed when the caller's page cap was reached; the tag list is then
    /// incomplete and must not be treated as exhaustive.
    pub complete: bool,
}

/// Builds a sanitized invalid-digest error.
fn invalid_digest(value: &str) -> RegistryError {
    RegistryError::InvalidDigest {
        value: error::sanitize_value(value),
    }
}

/// Builds a sanitized invalid-tag error.
fn invalid_tag(tag: &str) -> RegistryError {
    RegistryError::InvalidTag {
        tag: error::sanitize_value(tag),
    }
}

/// Validates a tag against the OCI tag grammar.
pub(crate) fn validate_tag(tag: &str) -> Result<()> {
    if tag.is_empty() || tag.len() > 128 {
        return Err(invalid_tag(tag));
    }
    let bytes = tag.as_bytes();
    let Some(first) = bytes.first().copied() else {
        return Err(invalid_tag(tag));
    };
    if !(first.is_ascii_alphanumeric() || first == b'_') {
        return Err(invalid_tag(tag));
    }
    if !bytes
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
    {
        return Err(invalid_tag(tag));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{OciDigest, RegistryRepository};
    use crate::error::RegistryError;

    #[test]
    fn parses_explicit_registries_and_repositories() -> Result<(), RegistryError> {
        let ghcr = RegistryRepository::parse("ghcr.io/argoproj/argo-cd")?;
        assert_eq!(ghcr.registry(), "ghcr.io");
        assert_eq!(ghcr.repository(), "argoproj/argo-cd");
        assert_eq!(ghcr.to_string(), "ghcr.io/argoproj/argo-cd");

        let local = RegistryRepository::parse("localhost:5000/owner/app")?;
        assert_eq!(local.registry(), "localhost:5000");
        assert_eq!(local.repository(), "owner/app");

        let upper = RegistryRepository::parse("GHCR.IO/owner/app")?;
        assert_eq!(upper.registry(), "ghcr.io");
        assert_eq!(upper.repository(), "owner/app");
        Ok(())
    }

    #[test]
    fn canonicalizes_docker_hub_aliases_and_library_namespace() -> Result<(), RegistryError> {
        let cases = [
            ("nginx", "registry-1.docker.io", "library/nginx"),
            ("library/nginx", "registry-1.docker.io", "library/nginx"),
            ("docker.io/nginx", "registry-1.docker.io", "library/nginx"),
            (
                "docker.io:443/nginx",
                "registry-1.docker.io",
                "library/nginx",
            ),
            (
                "index.docker.io/library/nginx",
                "registry-1.docker.io",
                "library/nginx",
            ),
            (
                "index.docker.io:443/library/nginx",
                "registry-1.docker.io",
                "library/nginx",
            ),
            (
                "registry-1.docker.io/library/nginx",
                "registry-1.docker.io",
                "library/nginx",
            ),
            (
                "registry-1.docker.io:443/library/nginx",
                "registry-1.docker.io",
                "library/nginx",
            ),
            ("docker.io/owner/app", "registry-1.docker.io", "owner/app"),
            (
                "docker.io:443/library/nginx",
                "registry-1.docker.io",
                "library/nginx",
            ),
            ("owner/app", "registry-1.docker.io", "owner/app"),
        ];
        for (input, registry, repository) in cases {
            let parsed = RegistryRepository::parse(input)?;
            assert_eq!(parsed.registry(), registry, "registry for {input}");
            assert_eq!(parsed.repository(), repository, "repository for {input}");
        }
        Ok(())
    }

    #[test]
    fn strips_default_https_port_for_non_hub_registries() -> Result<(), RegistryError> {
        let cases = [
            ("ghcr.io/argoproj/argo-cd", "ghcr.io", "argoproj/argo-cd"),
            (
                "ghcr.io:443/argoproj/argo-cd",
                "ghcr.io",
                "argoproj/argo-cd",
            ),
            (
                "GHCR.IO:443/argoproj/argo-cd",
                "ghcr.io",
                "argoproj/argo-cd",
            ),
            (
                "registry.example.com:443/owner/app",
                "registry.example.com",
                "owner/app",
            ),
            ("localhost:443/owner/app", "localhost", "owner/app"),
            ("localhost:5000/owner/app", "localhost:5000", "owner/app"),
        ];
        for (input, registry, repository) in cases {
            let parsed = RegistryRepository::parse(input)?;
            assert_eq!(parsed.registry(), registry, "registry for {input}");
            assert_eq!(parsed.repository(), repository, "repository for {input}");
        }
        Ok(())
    }

    #[test]
    fn rejects_invalid_and_insecure_repository_references() {
        let invalid = [
            "",
            " nginx",
            "nginx ",
            "docker.io/nginx?x=1",
            "docker.io/nginx#frag",
            "user:pass@docker.io/nginx",
            "docker.io/nginx/",
            "docker.io//nginx",
            "docker.io/Uppercase",
            "docker.io/owner/tag:latest",
            "docker.io/owner@sha256:abc",
            "https://docker.io/library/nginx",
            "ghcr.io",
        ];
        for input in invalid {
            assert!(
                RegistryRepository::parse(input).is_err(),
                "input {input:?} must be rejected"
            );
        }
        assert!(
            matches!(
                RegistryRepository::parse("http://docker.io/library/nginx"),
                Err(RegistryError::InsecureRegistry { .. })
            ),
            "plain HTTP registry URLs must be rejected as insecure"
        );
    }

    #[test]
    fn parses_and_formats_digests() -> Result<(), RegistryError> {
        let hex = "a".repeat(64);
        let value = format!("sha256:{hex}");
        let digest: OciDigest = value.parse()?;
        assert_eq!(digest.as_str(), value);
        assert_eq!(digest.to_string(), value);
        assert_eq!(
            OciDigest::sha256(b"").to_string(),
            format!(
                "sha256:{}",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
            )
        );
        Ok(())
    }

    #[test]
    fn rejects_malformed_digests() {
        let valid = "a".repeat(64);
        let uppercase = format!("sha256:{}", valid.to_ascii_uppercase());
        let short = format!("sha256:{}", &valid[..63]);
        let wrong_algorithm = format!("sha512:{valid}");
        let invalid = [
            String::new(),
            uppercase,
            short,
            wrong_algorithm,
            valid,
            "sha256:gg".to_owned(),
        ];
        for value in invalid {
            let parsed: Result<OciDigest, RegistryError> = value.parse();
            assert!(
                matches!(parsed, Err(RegistryError::InvalidDigest { .. })),
                "digest {value:?} must be rejected"
            );
        }
    }

    #[test]
    fn validates_tags() {
        for tag in ["latest", "v1.2.3", "_internal", "1.0.0-rc.1"] {
            assert!(
                super::validate_tag(tag).is_ok(),
                "tag {tag:?} must be valid"
            );
        }
        for tag in [
            "",
            ".hidden",
            "-dash",
            "has space",
            "has/slash",
            &"a".repeat(129),
        ] {
            assert!(
                super::validate_tag(tag).is_err(),
                "tag {tag:?} must be rejected"
            );
        }
    }

    #[test]
    fn redacts_credentials_from_invalid_digest_and_tag_errors() {
        let input = "user:secret@registry.example/repo?token=secret";
        let digest_error = OciDigest::parse(input).expect_err("digest must be rejected");
        let tag_error = super::validate_tag(input).expect_err("tag must be rejected");
        for error in [digest_error, tag_error] {
            for rendered in [error.to_string(), format!("{error:?}")] {
                assert!(!rendered.contains("user"), "{rendered}");
                assert!(!rendered.contains("secret"), "{rendered}");
                assert!(!rendered.contains('@'), "{rendered}");
                assert!(!rendered.contains('?'), "{rendered}");
                assert!(
                    rendered.contains("registry.example/repo"),
                    "sanitized value should remain useful: {rendered}"
                );
            }
        }
    }
}
