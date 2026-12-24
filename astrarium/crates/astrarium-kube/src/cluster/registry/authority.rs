//! Validation of Docker registry authorities.
//!
//! A Docker registry authority is a DNS name, IPv4 address, bracketed IPv6
//! address or `localhost`, optionally followed by a numeric port. Docker treats
//! a first path component without a dot, colon or `localhost` as a Docker Hub
//! namespace, so single-label names without a port are rejected here.

use std::net::{Ipv4Addr, Ipv6Addr};

use crate::cluster::ClusterError;

/// Validates and normalizes a Docker registry authority.
///
/// The returned value is lower-case for DNS names, uses canonical IP address
/// text, and preserves an optional numeric port in `1..=65535`. A single-label
/// host is accepted only when it is `localhost` or has an explicit port,
/// because Docker otherwise treats it as a Docker Hub namespace.
///
/// # Errors
///
/// Returns [`ClusterError::Registry`] when the authority is empty, contains
/// unsafe characters, has an invalid host label, IP address or port, or would
/// be treated as a Docker Hub namespace rather than a registry.
pub fn validate_registry_authority(authority: &str) -> Result<String, ClusterError> {
    validate_authority(authority, true)
}

/// Validates and normalizes a URL host authority for containerd mirror
/// endpoints.
///
/// Unlike [`validate_registry_authority`], valid single-label DNS/service
/// names are accepted without a port because containerd endpoint URLs may use
/// them even though Docker image references treat such names as Docker Hub
/// namespaces. Docker-compatible checks remain the caller's responsibility
/// before constructing host-side image references.
///
/// # Errors
///
/// Returns [`ClusterError::Registry`] when the authority is empty, contains
/// unsafe characters, has an invalid host label, IP address or port.
pub(crate) fn validate_url_authority(authority: &str) -> Result<String, ClusterError> {
    validate_authority(authority, false)
}

fn validate_authority(
    authority: &str,
    require_registry_marker: bool,
) -> Result<String, ClusterError> {
    if authority.is_empty() {
        return Err(ClusterError::Registry(
            "registry authority must not be empty".to_owned(),
        ));
    }
    if authority.chars().any(|character| {
        character.is_whitespace()
            || matches!(character, '/' | '\\' | '?' | '#' | '@' | '%' | '"' | '\'')
    }) {
        return Err(ClusterError::Registry(format!(
            "registry authority {authority:?} contains an invalid character"
        )));
    }

    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']').ok_or_else(|| {
            ClusterError::Registry(format!(
                "registry authority {authority:?} has an unclosed IPv6 bracket"
            ))
        })?;
        let address: Ipv6Addr = rest[..end].parse().map_err(|_| {
            ClusterError::Registry(format!(
                "registry authority {authority:?} has an invalid IPv6 address"
            ))
        })?;
        let after = &rest[end + 1..];
        let port = if after.is_empty() {
            None
        } else if let Some(port) = after.strip_prefix(':') {
            Some(parse_port(port, authority)?)
        } else {
            return Err(ClusterError::Registry(format!(
                "registry authority {authority:?} has unexpected characters after the IPv6 address"
            )));
        };
        (format!("[{address}]"), port)
    } else {
        if authority.matches(':').count() > 1 {
            return Err(ClusterError::Registry(format!(
                "registry authority {authority:?} must enclose an IPv6 address in brackets"
            )));
        }
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, Some(parse_port(port, authority)?)),
            None => (authority, None),
        };
        if host.contains('[') || host.contains(']') {
            return Err(ClusterError::Registry(format!(
                "registry authority {authority:?} has an invalid host"
            )));
        }
        (normalize_hostname(host, authority)?, port)
    };

    let has_port = port.is_some();
    let single_label = !host.starts_with('[') && !host.contains('.');
    if require_registry_marker && single_label && host != "localhost" && !has_port {
        return Err(ClusterError::Registry(format!(
            "registry authority {authority:?} is a single-label host and would be treated as Docker Hub; use a dotted host, IP address, localhost or an explicit port"
        )));
    }
    Ok(match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

fn parse_port(text: &str, authority: &str) -> Result<u16, ClusterError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ClusterError::Registry(format!(
            "registry authority {authority:?} has a non-numeric port"
        )));
    }
    let port: u16 = text.parse().map_err(|_| {
        ClusterError::Registry(format!(
            "registry authority {authority:?} has an out-of-range port"
        ))
    })?;
    if port == 0 {
        return Err(ClusterError::Registry(format!(
            "registry authority {authority:?} has an out-of-range port"
        )));
    }
    Ok(port)
}

fn normalize_hostname(host: &str, authority: &str) -> Result<String, ClusterError> {
    if host.is_empty() {
        return Err(ClusterError::Registry(format!(
            "registry authority {authority:?} has an empty host"
        )));
    }
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" {
        return Ok(lower);
    }
    if lower.contains('.')
        && lower
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        let address: Ipv4Addr = lower.parse().map_err(|_| {
            ClusterError::Registry(format!(
                "registry authority {authority:?} has an invalid IPv4 address"
            ))
        })?;
        return Ok(address.to_string());
    }
    if lower.len() > 253 {
        return Err(invalid_host(authority));
    }
    for label in lower.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(invalid_host(authority));
        }
    }
    Ok(lower)
}

fn invalid_host(authority: &str) -> ClusterError {
    ClusterError::Registry(format!(
        "registry authority {authority:?} has an invalid host name"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_registry_authorities_and_normalizes_them() {
        assert_eq!(
            validate_registry_authority("GHCR.IO").expect("dns"),
            "ghcr.io"
        );
        assert_eq!(
            validate_registry_authority("localhost").expect("localhost"),
            "localhost"
        );
        assert_eq!(
            validate_registry_authority("localhost:5000").expect("localhost port"),
            "localhost:5000"
        );
        assert_eq!(
            validate_registry_authority("192.0.2.10:5000").expect("ipv4"),
            "192.0.2.10:5000"
        );
        assert_eq!(
            validate_registry_authority("[2001:db8::1]:5000").expect("ipv6"),
            "[2001:db8::1]:5000"
        );
        assert_eq!(
            validate_registry_authority("mirror:5000").expect("single label with port"),
            "mirror:5000"
        );
        assert_eq!(
            validate_registry_authority("a-b.example.com:65535").expect("max port"),
            "a-b.example.com:65535"
        );
    }

    #[test]
    fn url_authority_allows_single_label_service_names() {
        assert_eq!(
            validate_url_authority("registry").expect("service name"),
            "registry"
        );
        assert_eq!(
            validate_url_authority("mirror:5000").expect("service port"),
            "mirror:5000"
        );
        assert!(validate_url_authority("mirror:0").is_err());
        assert!(validate_url_authority("-bad").is_err());
        assert!(validate_registry_authority("registry").is_err());
    }

    #[test]
    fn rejects_invalid_registry_authorities() {
        for authority in [
            "",
            "ghcr.io/path",
            "ghcr..io",
            "ghcr io",
            "ghcr\"io",
            "ghcr'io",
            "-ghcr.io",
            "ghcr-.io",
            "mirror",
            "foo:bar",
            "foo:0",
            "foo:65536",
            "foo:",
            "999.1.1.1",
            "2001:db8::1",
            "[2001:db8::1",
            "[2001:db8::1]extra",
            "foo_bar.example.com",
            "exämple.com",
        ] {
            assert!(
                validate_registry_authority(authority).is_err(),
                "{authority:?} must be rejected"
            );
        }
    }
}
