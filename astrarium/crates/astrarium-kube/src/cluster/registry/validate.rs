//! Validation of registry mirror configuration.
//!
//! Both kind node preparation and Astrarium image preflight validate mirrors
//! through this module so invalid upstreams, endpoints, duplicate mappings and
//! Docker-incompatible hosts fail the same way.

use std::collections::BTreeSet;

use url::Url;

use astrarium_suite::manifest::{HOST_PLACEHOLDER, RegistryMirror};

use super::mirror::{directories, normalize_upstream, resolve_endpoint};
use crate::cluster::ClusterError;

/// One validated registry mirror configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedRegistryMirror {
    /// The normalized upstream registry authority.
    pub upstream: String,
    /// The expanded and parsed mirror endpoint URL.
    pub endpoint: Url,
    /// Whether the endpoint is already the registry API root.
    pub override_path: bool,
    /// Whether containerd may fall back to the upstream registry.
    pub fallback: bool,
}

/// Validates configured registry mirrors and expands `{host}` placeholders.
///
/// Upstreams must be valid Docker registry authorities. Endpoint URLs must be
/// valid http(s) URLs with a valid host authority (single-label service names
/// are allowed for containerd endpoints), without credentials, query or
/// fragment. Duplicate upstream directories (including Docker Hub's
/// `registry-1.docker.io` alias) and duplicate endpoints are rejected.
///
/// # Errors
///
/// Returns [`ClusterError::Registry`] when a mirror is invalid, a placeholder
/// has no resolved host, or two mirrors map to the same directory or endpoint.
pub fn validate_registry_mirrors(
    mirrors: &[RegistryMirror],
    host: Option<&str>,
) -> Result<Vec<ValidatedRegistryMirror>, ClusterError> {
    let mut seen_directories = BTreeSet::new();
    let mut endpoints = BTreeSet::new();
    let mut validated = Vec::with_capacity(mirrors.len());
    for mirror in mirrors {
        let upstream = mirror.upstream.trim();
        let normalized_upstream = normalize_upstream(upstream)?;
        if mirror.endpoint.contains(HOST_PLACEHOLDER)
            && host.is_none_or(|value| value.trim().is_empty())
        {
            return Err(ClusterError::Registry(format!(
                "a registry mirror endpoint for {upstream} uses {HOST_PLACEHOLDER} but no host address was resolved"
            )));
        }
        let endpoint = resolve_endpoint(&mirror.endpoint, host.unwrap_or(""), upstream)?;

        for name in directories(&normalized_upstream) {
            if !seen_directories.insert(name.clone()) {
                return Err(ClusterError::Registry(format!(
                    "duplicate registry mirror for {name}"
                )));
            }
        }
        let endpoint_key = endpoint.as_str().to_owned();
        if !endpoints.insert(endpoint_key) {
            return Err(ClusterError::Registry(format!(
                "duplicate registry mirror endpoint {endpoint}"
            )));
        }

        validated.push(ValidatedRegistryMirror {
            upstream: normalized_upstream,
            endpoint,
            override_path: mirror.override_path,
            fallback: mirror.fallback,
        });
    }
    Ok(validated)
}

#[cfg(test)]
mod tests {
    use astrarium_suite::manifest::RegistryMirror;

    use super::*;

    fn mirror(upstream: &str, endpoint: &str) -> RegistryMirror {
        RegistryMirror {
            upstream: upstream.to_owned(),
            endpoint: endpoint.to_owned(),
            override_path: true,
            fallback: false,
        }
    }

    #[test]
    fn expands_placeholders_and_normalizes_upstreams() {
        let validated = validate_registry_mirrors(
            &[
                mirror("DOCKER.IO", "https://registry.example.com/v2/docker.io"),
                mirror("ghcr.io", "http://{host}:5002"),
            ],
            Some("192.0.2.10"),
        )
        .expect("valid mirrors");
        assert_eq!(validated[0].upstream, "docker.io");
        assert_eq!(validated[1].upstream, "ghcr.io");
        assert_eq!(validated[1].endpoint.as_str(), "http://192.0.2.10:5002/");
    }

    #[test]
    fn normalizes_docker_hub_aliases_and_rejects_alias_duplicates() {
        let validated = validate_registry_mirrors(
            &[mirror(
                "registry-1.docker.io",
                "https://registry.example.com/v2/docker.io",
            )],
            None,
        )
        .expect("alias upstream");
        assert_eq!(validated[0].upstream, "docker.io");

        for second in ["index.docker.io", "registry-1.docker.io", "docker.io"] {
            let error = validate_registry_mirrors(
                &[
                    mirror("docker.io", "https://registry.example.com/v2/docker.io"),
                    mirror(
                        second,
                        "https://registry.example.com/v2/registry-1.docker.io",
                    ),
                ],
                None,
            )
            .expect_err("alias duplicate");
            assert!(matches!(error, ClusterError::Registry(_)));
        }
    }

    #[test]
    fn rejects_invalid_upstreams_endpoints_and_duplicates() {
        for upstream in ["ghcr.io/path", "ghcr..io", "ghcr io", "mirror"] {
            assert!(
                validate_registry_mirrors(&[mirror(upstream, "https://mirror.example.com")], None)
                    .is_err(),
                "{upstream:?}"
            );
        }
        for endpoint in [
            "https://-bad.example.com",
            "https://mirror.example.com:0",
            "https://user:secret@mirror.example.com",
            "https://mirror.example.com/?token=secret",
            "{host}:5001",
            "ftp://registry.example.com",
            "user:secret@registry.example.com/v2/docker.io",
            "//user:secret@registry.example.com/v2/docker.io",
        ] {
            assert!(
                validate_registry_mirrors(&[mirror("docker.io", endpoint)], None).is_err(),
                "{endpoint:?}"
            );
        }
        assert!(validate_registry_mirrors(&[mirror("docker.io", "http://registry")], None).is_ok());
        let error = validate_registry_mirrors(
            &[mirror(
                "docker.io",
                "https://user:secret@mirror.example.com/v2/docker.io",
            )],
            None,
        )
        .expect_err("credentials rejected");
        let message = error.to_string();
        assert!(!message.contains("user"), "{message}");
        assert!(!message.contains("secret"), "{message}");
        assert!(
            validate_registry_mirrors(
                &[
                    mirror("docker.io", "https://registry.example.com/v2/docker.io"),
                    mirror("docker.io", "https://registry.example.com/v2/docker.io"),
                ],
                None
            )
            .is_err()
        );
        assert!(
            validate_registry_mirrors(
                &[
                    mirror("docker.io", "https://registry.example.com/v2/docker.io"),
                    mirror(
                        "registry-1.docker.io",
                        "https://registry.example.com/v2/registry-1.docker.io"
                    ),
                ],
                None
            )
            .is_err()
        );
        assert!(
            validate_registry_mirrors(
                &[
                    mirror("ghcr.io", "https://registry.example.com/v2/ghcr.io"),
                    mirror("quay.io", "https://registry.example.com/v2/ghcr.io"),
                ],
                None
            )
            .is_err()
        );
    }
}
