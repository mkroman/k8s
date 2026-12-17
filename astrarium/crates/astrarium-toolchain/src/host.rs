//! Host address resolution for chart repositories and registry mirrors.
//!
//! Both the chart repository served to Argo CD and the containerd registry
//! mirrors mounted into kind nodes need an address the cluster can reach. They
//! share the `ASTRARIUM_HOST_IP` override, the empty/`auto` sentinel, IPv6 URL
//! formatting and the default-gateway fallback, so this module is the single
//! implementation of those primitives. The callers keep their own precedence
//! orders.

use std::fs;
use std::net::IpAddr;

use thiserror::Error;
use url::Url;

/// The environment variable that overrides the host address Astrarium
/// advertises.
pub const HOST_IP_ENV: &str = "ASTRARIUM_HOST_IP";

/// An error from host address or HTTP URL formatting.
#[derive(Debug, Error, PartialEq, Eq)]
#[must_use]
pub enum HostError {
    /// The value is not an IPv4 or IPv6 address.
    #[error("expected an IPv4 or IPv6 address")]
    NotAnAddress,
    /// The host cannot be represented in an HTTP URL.
    #[error("{0}")]
    Url(String),
    /// The port cannot be represented in an HTTP URL.
    #[error("invalid port")]
    Port,
}

/// Returns `value` when it is a usable host override.
///
/// The value is trimmed. An empty value and the case-insensitive `auto`
/// sentinel mean "no override".
#[must_use]
pub fn usable(value: &str) -> Option<&str> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(value)
    }
}

/// Formats an IP address as a URL host, bracketing IPv6 addresses.
#[must_use]
pub fn format_host(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("[{address}]"),
    }
}

/// Parses an IPv4 or IPv6 address.
///
/// # Errors
///
/// Returns [`HostError::NotAnAddress`] when `value` is not an IP address.
pub fn parse_ip(value: &str) -> Result<IpAddr, HostError> {
    value.parse::<IpAddr>().map_err(|_| HostError::NotAnAddress)
}

/// Formats `http://host:port` for an IP address.
///
/// IPv6 addresses are bracketed, so `::1` becomes `http://[::1]:8080`.
///
/// # Errors
///
/// Returns [`HostError`] when the host or port cannot be represented in an
/// HTTP URL.
pub fn format_http_url(host: IpAddr, port: u16) -> Result<String, HostError> {
    let host = format_host(host);
    let mut url =
        Url::parse("http://localhost").map_err(|error| HostError::Url(error.to_string()))?;
    url.set_host(Some(&host))
        .map_err(|error| HostError::Url(error.to_string()))?;
    url.set_port(Some(port)).map_err(|()| HostError::Port)?;
    Ok(url.to_string().trim_end_matches('/').to_owned())
}

/// Returns the default-route address reported by the operating system.
#[must_use]
pub fn local_ip() -> Option<IpAddr> {
    match local_ip_address::local_ip() {
        Ok(address) => Some(address),
        Err(error) => {
            tracing::debug!(%error, "could not determine the local address");
            None
        }
    }
}

/// Reads the lowest-metric default gateway from `/proc/net/route`.
#[must_use]
pub fn read_default_gateway() -> Option<String> {
    let route = fs::read_to_string("/proc/net/route").ok()?;
    default_gateway_from_proc_route(&route)
}

/// Parses the lowest-metric default gateway from `/proc/net/route` contents.
///
/// The gateway column is a little-endian 32-bit integer in hexadecimal, for
/// example `010012AC` is `172.18.0.1`.
#[must_use]
pub fn default_gateway_from_proc_route(contents: &str) -> Option<String> {
    let mut best: Option<(u64, String)> = None;

    for line in contents.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 8 {
            continue;
        }
        if fields[1] != "00000000" {
            continue;
        }
        let flags = u32::from_str_radix(fields[3], 16).ok()?;
        if flags & 0x2 == 0 {
            // RTF_GATEWAY is not set: this is a direct route.
            continue;
        }
        let metric = fields[6].parse::<u64>().ok()?;
        let gateway = gateway_from_hex(fields[2])?;
        if best
            .as_ref()
            .is_none_or(|(best_metric, _)| metric < *best_metric)
        {
            best = Some((metric, gateway));
        }
    }

    best.map(|(_, gateway)| gateway)
}

fn gateway_from_hex(value: &str) -> Option<String> {
    if value.len() != 8 {
        return None;
    }
    let byte = |index: usize| u8::from_str_radix(&value[index..index + 2], 16).ok();
    Some(format!(
        "{}.{}.{}.{}",
        byte(6)?,
        byte(4)?,
        byte(2)?,
        byte(0)?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usable_treats_empty_and_auto_as_no_override() {
        assert_eq!(usable("192.0.2.10"), Some("192.0.2.10"));
        assert_eq!(usable(" 192.0.2.10 "), Some("192.0.2.10"));
        assert_eq!(usable("auto"), None);
        assert_eq!(usable("AUTO"), None);
        assert_eq!(usable("   "), None);
        assert_eq!(usable(""), None);
    }

    #[test]
    fn format_host_brackets_ipv6_addresses() {
        assert_eq!(format_host(IpAddr::from([192, 0, 2, 10])), "192.0.2.10");
        assert_eq!(format_host("::1".parse::<IpAddr>().expect("ipv6")), "[::1]");
    }

    #[test]
    fn parse_ip_accepts_plain_addresses_only() {
        assert_eq!(
            parse_ip("192.0.2.10").expect("ipv4"),
            IpAddr::from([192, 0, 2, 10])
        );
        assert_eq!(
            parse_ip("::1").expect("ipv6"),
            "::1".parse::<IpAddr>().expect("ipv6")
        );
        assert_eq!(parse_ip("example.test"), Err(HostError::NotAnAddress));
    }

    #[test]
    fn format_http_url_brackets_ipv6_hosts() {
        assert_eq!(
            format_http_url(IpAddr::from([192, 0, 2, 10]), 8080).expect("ipv4 URL"),
            "http://192.0.2.10:8080"
        );
        assert_eq!(
            format_http_url("::1".parse::<IpAddr>().expect("ipv6"), 8080).expect("ipv6 URL"),
            "http://[::1]:8080"
        );
    }

    #[test]
    fn default_gateway_uses_the_lowest_metric_gateway_route() {
        let route = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
eth0\t00000000\t010012AC\t0003\t0\t0\t100\t00000000\t0\t0\t0
eth1\t00000000\t01001BAC\t0003\t0\t0\t10\t00000000\t0\t0\t0
eth0\t0000FEA9\t00000000\t0001\t0\t0\t1000\t0000FFFF\t0\t0\t0
";
        assert_eq!(
            default_gateway_from_proc_route(route).as_deref(),
            Some("172.27.0.1")
        );
    }

    #[test]
    fn default_gateway_ignores_direct_routes() {
        let route = "\
Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT
eth0\t00000000\t00000000\t0001\t0\t0\t0\t00000000\t0\t0\t0
";
        assert_eq!(default_gateway_from_proc_route(route), None);
    }
}
