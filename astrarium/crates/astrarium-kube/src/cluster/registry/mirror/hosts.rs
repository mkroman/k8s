//! Mirror endpoint validation and `hosts.toml` rendering.
//!
//! Each validated mirror resolves to the containerd certificate directory
//! names it occupies and the rendered `hosts.toml` contents shared by those
//! directories. The parent module only orchestrates files and mounts.

use url::{Host, Url};

use astrarium_suite::manifest::HOST_PLACEHOLDER;

use crate::cluster::ClusterError;
use crate::cluster::registry::authority::{validate_registry_authority, validate_url_authority};
use crate::cluster::registry::validate::ValidatedRegistryMirror;

/// Renders one validated mirror into its containerd directories and
/// `hosts.toml` contents.
pub(super) fn render(mirror: &ValidatedRegistryMirror) -> (Vec<String>, String) {
    let endpoint = hosts_endpoint(&mirror.endpoint);
    let contents = hosts_toml(
        &upstream_server(&mirror.upstream),
        &endpoint,
        mirror.override_path,
        mirror.fallback,
    );
    (directories(&mirror.upstream), contents)
}

pub(crate) fn directories(upstream: &str) -> Vec<String> {
    if upstream == "docker.io" {
        vec!["docker.io".to_owned(), "registry-1.docker.io".to_owned()]
    } else {
        vec![upstream.to_owned()]
    }
}

fn hosts_endpoint(endpoint: &Url) -> String {
    endpoint.as_str().trim_end_matches('/').to_owned()
}

pub(crate) fn resolve_endpoint(
    endpoint: &str,
    host: &str,
    upstream: &str,
) -> Result<Url, ClusterError> {
    let endpoint = endpoint.replace(HOST_PLACEHOLDER, host);
    let endpoint_url = Url::parse(&endpoint).map_err(|error| {
        ClusterError::Registry(format!(
            "mirror endpoint for {upstream} is not a URL: {error}"
        ))
    })?;
    if !matches!(endpoint_url.scheme(), "http" | "https") || endpoint_url.host_str().is_none() {
        return Err(ClusterError::Registry(format!(
            "mirror endpoint for {upstream} must be an http(s) URL with a host"
        )));
    }
    if !endpoint_url.username().is_empty() || endpoint_url.password().is_some() {
        return Err(ClusterError::Registry(format!(
            "mirror endpoint for {upstream} must not include credentials"
        )));
    }
    if endpoint_url.query().is_some() || endpoint_url.fragment().is_some() {
        return Err(ClusterError::Registry(format!(
            "mirror endpoint for {upstream} must not include a query or fragment"
        )));
    }
    validate_endpoint_host(&endpoint_url, upstream)?;
    Ok(endpoint_url)
}

fn validate_endpoint_host(endpoint: &Url, upstream: &str) -> Result<(), ClusterError> {
    let host = match endpoint.host() {
        Some(Host::Domain(domain)) => domain.to_owned(),
        Some(Host::Ipv4(address)) => address.to_string(),
        Some(Host::Ipv6(address)) => format!("[{address}]"),
        None => {
            return Err(ClusterError::Registry(format!(
                "mirror endpoint for {upstream} must be an http(s) URL with a host"
            )));
        }
    };
    let authority = match endpoint.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    validate_url_authority(&authority).map_err(|error| {
        ClusterError::Registry(format!(
            "mirror endpoint for {upstream} has an invalid host: {error}"
        ))
    })?;
    Ok(())
}

pub(crate) fn normalize_upstream(upstream: &str) -> Result<String, ClusterError> {
    if upstream.is_empty() {
        return Err(ClusterError::Registry(
            "registry mirror upstream must not be empty".to_owned(),
        ));
    }
    let normalized = validate_registry_authority(upstream).map_err(|_| {
        ClusterError::Registry(format!(
            "registry mirror upstream {upstream:?} is not a registry host"
        ))
    })?;
    Ok(match normalized.as_str() {
        "registry-1.docker.io" | "index.docker.io" => "docker.io".to_owned(),
        _ => normalized,
    })
}

fn upstream_server(upstream: &str) -> String {
    if upstream == "docker.io" {
        "https://registry-1.docker.io".to_owned()
    } else {
        format!("https://{upstream}")
    }
}

fn hosts_toml(server: &str, endpoint: &str, override_path: bool, fallback: bool) -> String {
    let server_line = if fallback {
        format!("server = \"{server}\"\n\n")
    } else {
        String::new()
    };
    let override_line = if override_path {
        "\n  override_path = true"
    } else {
        ""
    };
    format!(
        "{server_line}[host.\"{endpoint}\"]\n  capabilities = [\"pull\", \"resolve\"]{override_line}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validated(
        upstream: &str,
        endpoint: &str,
        override_path: bool,
        fallback: bool,
    ) -> ValidatedRegistryMirror {
        ValidatedRegistryMirror {
            upstream: normalize_upstream(upstream.trim()).expect("valid upstream"),
            endpoint: Url::parse(endpoint).expect("valid endpoint"),
            override_path,
            fallback,
        }
    }

    fn registry_message(error: ClusterError) -> String {
        match error {
            ClusterError::Registry(message) => message,
            other => panic!("expected registry error, got {other}"),
        }
    }

    #[test]
    fn docker_hub_renders_aliases_and_upstream_server() {
        let mirror = validated(" docker.io ", "http://192.0.2.10:5000", false, true);
        let (directories, contents) = render(&mirror);
        assert_eq!(directories, ["docker.io", "registry-1.docker.io"]);
        assert_eq!(
            contents,
            "server = \"https://registry-1.docker.io\"\n\n[host.\"http://192.0.2.10:5000\"]\n  capabilities = [\"pull\", \"resolve\"]\n"
        );
    }

    #[test]
    fn plain_upstream_without_fallback_or_override_renders_only_the_host() {
        let mirror = validated("ghcr.io", "https://mirror.example.com", false, false);
        let (directories, contents) = render(&mirror);
        assert_eq!(directories, ["ghcr.io"]);
        assert_eq!(
            contents,
            "[host.\"https://mirror.example.com\"]\n  capabilities = [\"pull\", \"resolve\"]\n"
        );
    }

    #[test]
    fn override_path_renders_without_fallback_server() {
        let contents = hosts_toml("https://quay.io", "http://mirror.example.com", true, false);
        assert_eq!(
            contents,
            "[host.\"http://mirror.example.com\"]\n  capabilities = [\"pull\", \"resolve\"]\n  override_path = true\n"
        );
    }

    #[test]
    fn endpoint_with_trailing_slash_renders_canonically() {
        let mirror = validated("ghcr.io", "https://mirror.example.com/", false, false);
        let (_, contents) = render(&mirror);
        assert!(contents.contains("[host.\"https://mirror.example.com\"]"));
    }

    #[test]
    fn docker_hub_upstream_aliases_normalize_to_docker_io() {
        for alias in [
            "registry-1.docker.io",
            "index.docker.io",
            "REGISTRY-1.DOCKER.IO",
        ] {
            assert_eq!(
                normalize_upstream(alias).expect("valid alias"),
                "docker.io",
                "{alias}"
            );
        }
        let mirror = validated(
            "registry-1.docker.io",
            "https://registry.example.com/v2/docker.io",
            true,
            false,
        );
        let (directories, contents) = render(&mirror);
        assert_eq!(directories, ["docker.io", "registry-1.docker.io"]);
        assert_eq!(
            contents,
            "[host.\"https://registry.example.com/v2/docker.io\"]\n  capabilities = [\"pull\", \"resolve\"]\n  override_path = true\n"
        );
    }

    #[test]
    fn invalid_upstream_hosts_are_rejected() {
        for upstream in ["ghcr.io/path", "ghcr..io", "ghcr io", "ghcr\"io", "ghcr'io"] {
            let error = normalize_upstream(upstream).expect_err("invalid upstream");
            assert_eq!(
                registry_message(error),
                format!("registry mirror upstream {upstream:?} is not a registry host")
            );
        }
    }

    #[test]
    fn invalid_endpoints_are_rejected() {
        let error =
            resolve_endpoint("{host}:5001", "192.0.2.10", "quay.io").expect_err("no scheme");
        assert!(
            registry_message(error).starts_with("mirror endpoint for quay.io is not a URL:"),
            "{}",
            registry_message(resolve_endpoint("{host}:5001", "192.0.2.10", "quay.io").unwrap_err())
        );

        let error =
            resolve_endpoint("ftp://{host}:5001", "192.0.2.10", "quay.io").expect_err("bad scheme");
        assert_eq!(
            registry_message(error),
            "mirror endpoint for quay.io must be an http(s) URL with a host"
        );
    }

    #[test]
    fn malformed_endpoints_with_credentials_never_leak_secrets() {
        for endpoint in [
            "https://user:secret@registry.example.com/v2/docker.io",
            "https://registry.example.com/v2/docker.io?token=secret",
            "https://registry.example.com/v2/docker.io#secret",
            "user:secret@registry.example.com/v2/docker.io",
            "//user:secret@registry.example.com/v2/docker.io",
        ] {
            let error =
                resolve_endpoint(endpoint, "192.0.2.10", "docker.io").expect_err("unsafe endpoint");
            let message = registry_message(error);
            assert!(!message.contains("user"), "{endpoint}: {message}");
            assert!(!message.contains("secret"), "{endpoint}: {message}");
            assert!(!message.contains("token"), "{endpoint}: {message}");
        }
    }
}
