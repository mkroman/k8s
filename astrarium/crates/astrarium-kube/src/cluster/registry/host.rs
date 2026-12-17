//! Registry host resolution.
//!
//! The resolved host is the address kind nodes use to reach the host's
//! registry mirror. Authentication and mirror layout live in `auth` and
//! `mirror`.

use std::net::IpAddr;

use astrarium_toolchain::host;
use astrarium_toolchain::host::HOST_IP_ENV;

use crate::cluster::ClusterError;

/// Resolves the host address reachable from kind nodes.
///
/// The resolution order is:
///
/// 1. the `ASTRARIUM_HOST_IP` environment variable,
/// 2. the manifest's `registry.host`, unless it is `auto`,
/// 3. the default-route address reported by
///    [`astrarium_toolchain::host::local_ip`],
/// 4. the gateway of the lowest-metric default route in `/proc/net/route`.
///
/// The last fallback is the Docker bridge gateway on a typical developer
/// machine. It is documented rather than guessed: when none of the sources
/// yields an address, cluster creation fails with an actionable error instead
/// of mounting an unreachable mirror.
///
/// # Errors
///
/// Returns [`ClusterError::Registry`] when no host address can be resolved.
pub fn resolve_registry_host(manifest_host: &str) -> Result<String, ClusterError> {
    let environment = std::env::var(HOST_IP_ENV).ok();
    let local = host::local_ip();
    let gateway = host::read_default_gateway();
    choose_host(
        environment.as_deref(),
        manifest_host,
        local,
        gateway.as_deref(),
    )
}

fn choose_host(
    environment: Option<&str>,
    manifest_host: &str,
    local: Option<IpAddr>,
    gateway: Option<&str>,
) -> Result<String, ClusterError> {
    if let Some(value) = environment.map(str::trim).filter(|value| !value.is_empty()) {
        return normalize_host(value);
    }

    if let Some(configured) = host::usable(manifest_host) {
        return normalize_host(configured);
    }

    if let Some(address) = local {
        return Ok(host::format_host(address));
    }

    if let Some(address) = gateway {
        return normalize_host(address);
    }

    Err(ClusterError::Registry(format!(
        "could not determine the host address reachable from kind nodes; set {HOST_IP_ENV} or registry.host in astrarium.toml"
    )))
}

fn normalize_host(value: &str) -> Result<String, ClusterError> {
    if value.is_empty() {
        return Err(ClusterError::Registry(
            "registry host must not be empty".to_owned(),
        ));
    }
    if value
        .chars()
        .any(|character| character.is_whitespace() || matches!(character, '/' | '"' | '\''))
    {
        return Err(ClusterError::Registry(format!(
            "registry host {value:?} contains an invalid character"
        )));
    }
    if let Ok(address) = host::parse_ip(value) {
        return Ok(host::format_host(address));
    }
    if value.contains(':') {
        return Err(ClusterError::Registry(format!(
            "registry host {value:?} must not include a port; the mirror endpoint supplies the port"
        )));
    }
    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_precedence_is_environment_then_manifest_then_local_then_gateway() {
        let local = Some(IpAddr::from([192, 0, 2, 20]));
        assert_eq!(
            choose_host(Some("192.0.2.10"), "192.0.2.11", local, Some("172.18.0.1"))
                .expect("environment wins"),
            "192.0.2.10"
        );
        assert_eq!(
            choose_host(None, "192.0.2.11", local, Some("172.18.0.1")).expect("manifest wins"),
            "192.0.2.11"
        );
        assert_eq!(
            choose_host(None, "auto", local, Some("172.18.0.1")).expect("local address wins"),
            "192.0.2.20"
        );
        assert_eq!(
            choose_host(None, "auto", None, Some("172.18.0.1")).expect("gateway fallback"),
            "172.18.0.1"
        );
    }

    #[test]
    fn host_resolution_rejects_an_empty_result() {
        let error = choose_host(None, "auto", None, None).expect_err("no address");
        assert!(matches!(error, ClusterError::Registry(_)));
    }

    #[test]
    fn ipv6_hosts_are_bracketed_for_urls() {
        assert_eq!(
            choose_host(Some("2001:db8::1"), "auto", None, None).expect("ipv6"),
            "[2001:db8::1]"
        );
    }

    #[test]
    fn registry_hosts_must_not_include_a_port() {
        let error =
            choose_host(Some("192.0.2.10:5000"), "auto", None, None).expect_err("host with port");
        match error {
            ClusterError::Registry(message) => {
                assert!(message.contains("must not include a port"), "{message}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }
}
