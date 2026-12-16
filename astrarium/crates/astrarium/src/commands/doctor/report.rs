//! Doctor report data model and human-readable rendering.

use std::path::PathBuf;

use serde::Serialize;

/// Aggregated result of `astrarium doctor`.
#[derive(Debug, Serialize)]
pub(super) struct DoctorReport {
    pub(super) ok: bool,
    pub(super) tools: Vec<ToolStatus>,
    pub(super) manifest: Option<ManifestStatus>,
    pub(super) services: Vec<ServiceStatus>,
    pub(super) config_path: PathBuf,
    pub(super) warnings: Vec<String>,
    pub(super) errors: Vec<String>,
}

/// Availability and version information for one required tool.
#[derive(Debug, Serialize)]
pub(super) struct ToolStatus {
    pub(super) name: &'static str,
    pub(super) program: String,
    pub(super) path: Option<String>,
    pub(super) version: Option<String>,
    pub(super) ok: bool,
    pub(super) error: Option<String>,
}

/// Validation summary for the loaded manifest.
#[derive(Debug, Serialize)]
pub(super) struct ManifestStatus {
    pub(super) path: Option<PathBuf>,
    pub(super) suite: String,
    pub(super) apps: usize,
    pub(super) projects: usize,
    pub(super) namespaces: usize,
    pub(super) valid: bool,
    pub(super) error: Option<String>,
}

/// Reachability status for one configured service endpoint.
#[derive(Debug, Serialize)]
pub(super) struct ServiceStatus {
    pub(super) name: String,
    pub(super) endpoint: String,
    pub(super) reachable: bool,
    pub(super) error: Option<String>,
}

/// Prints the report in human-readable form.
pub(super) fn print_human(report: &DoctorReport) {
    println!("Astrarium doctor");
    println!("  config: {}", report.config_path.display());
    println!("  tools:");
    for tool in &report.tools {
        let marker = if tool.ok { "ok" } else { "missing" };
        let path = tool.path.as_deref().unwrap_or("-");
        let version = tool.version.as_deref().unwrap_or("-");
        println!("    {:<10} {marker:<8} {path} ({version})", tool.name);
        if let Some(error) = &tool.error {
            println!("      {error}");
        }
    }
    if let Some(manifest) = &report.manifest {
        println!(
            "  manifest: {} apps, {} projects, {} namespaces — {}",
            manifest.apps,
            manifest.projects,
            manifest.namespaces,
            if manifest.valid { "valid" } else { "invalid" }
        );
        if let Some(error) = &manifest.error {
            println!("    {error}");
        }
    } else {
        println!("  manifest: not loaded");
    }
    if !report.services.is_empty() {
        println!("  services:");
        for service in &report.services {
            let marker = if service.reachable {
                "ok"
            } else {
                "unreachable"
            };
            println!("    {:<24} {marker:<12} {}", service.name, service.endpoint);
            if let Some(error) = &service.error {
                println!("      {error}");
            }
        }
    }
    for warning in &report.warnings {
        println!("  warning: {warning}");
    }
    for error in &report.errors {
        println!("  error: {error}");
    }
    println!(
        "  result: {}",
        if report.ok { "ready" } else { "not ready" }
    );
}
