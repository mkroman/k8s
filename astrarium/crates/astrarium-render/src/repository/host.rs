//! Host address resolution and repository URL formatting.

use std::net::{IpAddr, Ipv4Addr};

use tracing::debug;

use astrarium_toolchain::host::{self, HostError};

use crate::error::RenderError;

/// Resolves the host address advertised to Argo CD.
///
/// The order is: the explicit value, `ASTRARIUM_HOST_IP`, the default-route
/// address reported by `local-ip-address`, then `127.0.0.1`. An explicit value
/// that is not an IP address is an error; the loopback fallback is only used
/// when automatic detection fails.
///
/// # Errors
///
/// Returns [`RenderError::Host`] when an explicit host is not an IP address.
pub fn resolve_host(explicit: Option<&str>) -> Result<IpAddr, RenderError> {
    if let Some(value) = explicit.and_then(host::usable) {
        return parse_host(value);
    }
    if let Ok(value) = std::env::var(host::HOST_IP_ENV)
        && let Some(value) = host::usable(&value)
    {
        return parse_host(value);
    }
    host::local_ip().map_or_else(
        || {
            debug!("could not determine the host address; using loopback");
            Ok(IpAddr::V4(Ipv4Addr::LOCALHOST))
        },
        Ok,
    )
}

fn parse_host(value: &str) -> Result<IpAddr, RenderError> {
    host::parse_ip(value).map_err(|error| render_host_error(value, &error))
}

fn render_host_error(value: &str, error: &HostError) -> RenderError {
    RenderError::Host {
        value: value.to_owned(),
        message: error.to_string(),
    }
}

/// Formats a repository URL.
///
/// # Errors
///
/// Returns [`RenderError::Host`] when the host or port cannot be represented
/// in an HTTP URL.
pub(super) fn format_url(address: IpAddr, port: u16) -> Result<String, RenderError> {
    host::format_http_url(address, port)
        .map_err(|error| render_host_error(&host::format_host(address), &error))
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn formats_ipv4_and_ipv6_urls() {
        assert_eq!(
            super::format_url(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)), 8080).expect("ipv4 URL"),
            "http://192.0.2.10:8080"
        );
        assert_eq!(
            super::format_url("::1".parse::<IpAddr>().expect("ipv6"), 8080).expect("ipv6 URL"),
            "http://[::1]:8080"
        );
    }

    #[test]
    fn explicit_hosts_must_be_ip_addresses() {
        assert_eq!(
            super::resolve_host(Some("127.0.0.1")).expect("host"),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        let error = super::resolve_host(Some("example.test")).expect_err("hostname rejected");
        assert!(
            error
                .to_string()
                .contains("expected an IPv4 or IPv6 address"),
            "{error}"
        );
        assert_eq!(
            super::resolve_host(Some("auto")).expect("auto"),
            super::resolve_host(None).expect("auto")
        );
    }
}
