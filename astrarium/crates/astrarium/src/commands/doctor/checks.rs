//! Tool availability and service reachability checks for `astrarium doctor`.

use std::time::Duration;

use astrarium_kube::cluster;
use astrarium_suite::Manifest;
use astrarium_suite::manifest::HOST_PLACEHOLDER;
use astrarium_toolchain::command::{CommandRunner, CommandSpec, Tool};
use tokio::net::TcpStream;
use url::{Host, Url};

use super::report::{ServiceStatus, ToolStatus};

/// Checks that a tool is on `PATH` and reports its version.
pub(super) async fn check_tool<R: CommandRunner>(
    runner: &R,
    tool: Tool,
    program: String,
) -> ToolStatus {
    let name = tool.as_str();
    let resolved = which::which(&program);
    let path = resolved
        .as_ref()
        .ok()
        .map(|path| path.display().to_string());
    if resolved.is_err() {
        return ToolStatus {
            name,
            program,
            path: None,
            version: None,
            ok: false,
            error: Some("not found on PATH".to_owned()),
        };
    }

    let spec = CommandSpec::with_program(tool, program.clone())
        .arg("version")
        .timeout(Duration::from_secs(10));
    match runner.run(spec).await {
        Ok(output) => {
            let version = output
                .stdout
                .lines()
                .next()
                .map(str::trim)
                .filter(|line| !line.is_empty());
            ToolStatus {
                name,
                program,
                path,
                version: version.map(str::to_owned),
                ok: true,
                error: None,
            }
        }
        Err(error) => ToolStatus {
            name,
            program,
            path,
            version: None,
            ok: false,
            error: Some(error.to_string()),
        },
    }
}

/// Checks configured telemetry and registry endpoints, recording warnings.
pub(super) async fn check_services(
    manifest: &Manifest,
    warnings: &mut Vec<String>,
) -> Vec<ServiceStatus> {
    let mut services = Vec::new();

    if manifest.telemetry.enabled {
        services.push(check_service("jaeger-otlp", &manifest.telemetry.otlp_endpoint).await);
    }

    if manifest.registry.enabled && !manifest.registry.mirrors.is_empty() {
        match cluster::resolve_registry_host(&manifest.registry.host) {
            Ok(host) => {
                for mirror in &manifest.registry.mirrors {
                    let endpoint = substitute_host(&mirror.endpoint, &host);
                    services.push(
                        check_service(&format!("registry-{}", mirror.upstream), &endpoint).await,
                    );
                }
            }
            Err(error) => warnings.push(format!(
                "could not resolve the registry mirror host; skipping registry checks: {error}"
            )),
        }
    }

    for service in &services {
        if !service.reachable {
            warnings.push(format!(
                "{} at {} is not reachable ({}); start the local services with `docker compose -f astrarium/compose.yaml up -d`",
                service.name,
                service.endpoint,
                service.error.as_deref().unwrap_or("unknown error")
            ));
        }
    }

    services
}

fn substitute_host(endpoint: &str, host: &str) -> String {
    let mut rendered = String::with_capacity(endpoint.len());
    for (index, part) in endpoint.split(HOST_PLACEHOLDER).enumerate() {
        if index > 0 {
            rendered.push_str(host);
        }
        rendered.push_str(part);
    }
    rendered
}

async fn check_service(name: &str, endpoint: &str) -> ServiceStatus {
    let Some((host, port)) = parse_endpoint(endpoint) else {
        return ServiceStatus {
            name: name.to_owned(),
            endpoint: endpoint.to_owned(),
            reachable: false,
            error: Some("not an http(s) URL with a host and port".to_owned()),
        };
    };

    match tokio::time::timeout(
        Duration::from_millis(750),
        TcpStream::connect((host.as_str(), port)),
    )
    .await
    {
        Ok(Ok(_stream)) => ServiceStatus {
            name: name.to_owned(),
            endpoint: endpoint.to_owned(),
            reachable: true,
            error: None,
        },
        Ok(Err(error)) => ServiceStatus {
            name: name.to_owned(),
            endpoint: endpoint.to_owned(),
            reachable: false,
            error: Some(error.to_string()),
        },
        Err(_) => ServiceStatus {
            name: name.to_owned(),
            endpoint: endpoint.to_owned(),
            reachable: false,
            error: Some("connection timed out".to_owned()),
        },
    }
}

fn parse_endpoint(endpoint: &str) -> Option<(String, u16)> {
    let url = Url::parse(endpoint).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let port = url.port_or_known_default()?;
    let host = match url.host()? {
        Host::Domain(domain) => domain.to_owned(),
        Host::Ipv4(address) => address.to_string(),
        Host::Ipv6(address) => address.to_string(),
    };
    Some((host, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_service_endpoints() {
        assert_eq!(
            parse_endpoint("http://localhost:4317"),
            Some(("localhost".to_owned(), 4317))
        );
        assert_eq!(
            parse_endpoint("https://example.test/path"),
            Some(("example.test".to_owned(), 443))
        );
        assert_eq!(
            parse_endpoint("http://[2001:db8::1]:5000"),
            Some(("2001:db8::1".to_owned(), 5000))
        );
        assert_eq!(
            parse_endpoint("http://user:pass@127.0.0.1:5000"),
            Some(("127.0.0.1".to_owned(), 5000))
        );
        assert_eq!(parse_endpoint("unix:///var/run/socket"), None);
        assert_eq!(parse_endpoint("http://localhost:not-a-port"), None);
    }
}
