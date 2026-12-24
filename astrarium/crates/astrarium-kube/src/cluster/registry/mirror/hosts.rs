//! Mirror endpoint validation and `hosts.toml` rendering.
//!
//! Each configured `RegistryMirror` resolves to the containerd certificate
//! directory names it occupies and the rendered `hosts.toml` contents shared by
//! those directories. The parent module only orchestrates files and mounts.

use url::{Host, Url};

use astrarium_suite::manifest::{HOST_PLACEHOLDER, RegistryMirror};

use crate::cluster::ClusterError;
use crate::cluster::registry::authority::{validate_registry_authority, validate_url_authority};

/// Resolves one mirror into its directory names and rendered `hosts.toml`.
pub(super) fn render(
    mirror: &RegistryMirror,
    host: &str,
) -> Result<(Vec<String>, String), ClusterError> {
    let upstream = mirror.upstream.trim();
    let normalized = normalize_upstream(upstream)?;
    let (endpoint, _) = resolve_endpoint(&mirror.endpoint, host, upstream)?;
    let contents = hosts_toml(
        &upstream_server(&normalized),
        &endpoint,
        mirror.override_path,
        mirror.fallback,
    );
    let directories = if normalized == "docker.io" {
        vec!["docker.io".to_owned(), "registry-1.docker.io".to_owned()]
    } else {
        vec![normalized]
    };
    Ok((directories, contents))
}

pub(in super::super) fn endpoint_host(endpoint: &str) -> Option<String> {
    let endpoint = Url::parse(endpoint).ok()?;
    endpoint.host_str().map(str::to_owned)
}

pub(crate) fn resolve_endpoint(
    endpoint: &str,
    host: &str,
    upstream: &str,
) -> Result<(String, Url), ClusterError> {
    let endpoint = endpoint.replace(HOST_PLACEHOLDER, host);
    let redacted = redact_endpoint_text(&endpoint);
    let endpoint_url = Url::parse(&endpoint).map_err(|error| {
        ClusterError::Registry(format!(
            "mirror endpoint {redacted:?} for {upstream} is not a URL: {error}"
        ))
    })?;
    if !matches!(endpoint_url.scheme(), "http" | "https") || endpoint_url.host_str().is_none() {
        return Err(ClusterError::Registry(format!(
            "mirror endpoint {redacted:?} for {upstream} must be an http(s) URL with a host"
        )));
    }
    if !endpoint_url.username().is_empty() || endpoint_url.password().is_some() {
        return Err(ClusterError::Registry(format!(
            "mirror endpoint {redacted:?} for {upstream} must not include credentials"
        )));
    }
    if endpoint_url.query().is_some() || endpoint_url.fragment().is_some() {
        return Err(ClusterError::Registry(format!(
            "mirror endpoint {redacted:?} for {upstream} must not include a query or fragment"
        )));
    }
    validate_endpoint_host(&endpoint_url, &redacted, upstream)?;
    Ok((endpoint, endpoint_url))
}

fn redact_endpoint_text(text: &str) -> String {
    let mut value = text.to_owned();
    if let Some(index) = value.find(['?', '#']) {
        value.truncate(index);
    }
    let authority_start = value.find("://").map_or_else(
        || {
            if value.starts_with("//") { 2 } else { 0 }
        },
        |index| index + 3,
    );
    if authority_start < value.len() {
        let authority_end = value[authority_start..]
            .find('/')
            .map_or(value.len(), |offset| authority_start + offset);
        if let Some(at_offset) = value[authority_start..authority_end].rfind('@') {
            value.replace_range(authority_start..=authority_start + at_offset, "");
        }
    }
    value
}

fn validate_endpoint_host(
    endpoint: &Url,
    endpoint_text: &str,
    upstream: &str,
) -> Result<(), ClusterError> {
    let host = match endpoint.host() {
        Some(Host::Domain(domain)) => domain.to_owned(),
        Some(Host::Ipv4(address)) => address.to_string(),
        Some(Host::Ipv6(address)) => format!("[{address}]"),
        None => {
            return Err(ClusterError::Registry(format!(
                "mirror endpoint {endpoint_text:?} for {upstream} must be an http(s) URL with a host"
            )));
        }
    };
    let authority = match endpoint.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    validate_url_authority(&authority).map_err(|error| {
        ClusterError::Registry(format!(
            "mirror endpoint {endpoint_text:?} for {upstream} has an invalid host: {error}"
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
    validate_registry_authority(upstream).map_err(|_| {
        ClusterError::Registry(format!(
            "registry mirror upstream {upstream:?} is not a registry host"
        ))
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

    fn mirror(upstream: &str, endpoint: &str) -> RegistryMirror {
        RegistryMirror {
            upstream: upstream.to_owned(),
            endpoint: endpoint.to_owned(),
            override_path: false,
            fallback: true,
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
        let (directories, contents) =
            render(&mirror(" docker.io ", "http://{host}:5000"), "192.0.2.10")
                .expect("rendered mirror");
        assert_eq!(directories, ["docker.io", "registry-1.docker.io"]);
        assert_eq!(
            contents,
            "server = \"https://registry-1.docker.io\"\n\n[host.\"http://192.0.2.10:5000\"]\n  capabilities = [\"pull\", \"resolve\"]\n"
        );
    }

    #[test]
    fn plain_upstream_without_fallback_or_override_renders_only_the_host() {
        let (directories, contents) = render(
            &RegistryMirror {
                upstream: "ghcr.io".to_owned(),
                endpoint: "https://mirror.example.com".to_owned(),
                override_path: false,
                fallback: false,
            },
            "192.0.2.10",
        )
        .expect("rendered mirror");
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
    fn empty_and_trimmed_upstreams_are_rejected() {
        let error = render(&mirror("", "http://{host}:5000"), "192.0.2.10").expect_err("empty");
        assert_eq!(
            registry_message(error),
            "registry mirror upstream must not be empty"
        );

        let error =
            render(&mirror("  ", "http://{host}:5000"), "192.0.2.10").expect_err("whitespace");
        assert_eq!(
            registry_message(error),
            "registry mirror upstream must not be empty"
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
        let error = render(&mirror("quay.io", "{host}:5001"), "192.0.2.10").expect_err("no scheme");
        assert!(
            registry_message(error)
                .starts_with("mirror endpoint \"192.0.2.10:5001\" for quay.io is not a URL:")
        );

        let error =
            render(&mirror("quay.io", "ftp://{host}:5001"), "192.0.2.10").expect_err("bad scheme");
        assert_eq!(
            registry_message(error),
            "mirror endpoint \"ftp://192.0.2.10:5001\" for quay.io must be an http(s) URL with a host"
        );
    }

    #[test]
    fn single_label_endpoint_hosts_are_allowed_for_containerd() {
        let contents = render(&mirror("docker.io", "http://registry"), "192.0.2.10")
            .expect("single-label endpoint");
        assert!(contents.1.contains("[host.\"http://registry\"]"));
        let contents = render(&mirror("ghcr.io", "https://mirror"), "192.0.2.10")
            .expect("single-label endpoint");
        assert!(contents.1.contains("[host.\"https://mirror\"]"));
    }

    #[test]
    fn endpoint_credentials_queries_and_fragments_are_rejected_without_leaking() {
        for endpoint in [
            "https://user:secret@registry.example.com/v2/docker.io",
            "https://registry.example.com/v2/docker.io?token=secret",
            "https://registry.example.com/v2/docker.io#secret",
            "user:secret@registry.example.com/v2/docker.io",
            "//user:secret@registry.example.com/v2/docker.io",
        ] {
            let error =
                render(&mirror("docker.io", endpoint), "192.0.2.10").expect_err("unsafe endpoint");
            let message = registry_message(error);
            assert!(!message.contains("user"), "{endpoint}: {message}");
            assert!(!message.contains("secret"), "{endpoint}: {message}");
            assert!(!message.contains("token"), "{endpoint}: {message}");
        }
    }

    #[test]
    fn endpoint_host_extracts_parsed_url_hosts() {
        assert_eq!(
            endpoint_host("http://192.0.2.10:5000/v2"),
            Some("192.0.2.10".to_owned())
        );
        assert_eq!(endpoint_host("not a url"), None);
    }
}
