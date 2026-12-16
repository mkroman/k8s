//! `astrarium doctor`.

use std::path::PathBuf;

use astrarium_suite::Manifest;
use astrarium_toolchain::command::{RealCommandRunner, Tool};
use miette::{IntoDiagnostic, Result};

use crate::cli::DoctorArgs;

use self::checks::{check_services, check_tool};
use self::report::{DoctorReport, ManifestStatus, print_human};

mod checks;
mod report;

/// Runs the doctor command.
pub(crate) async fn run(manifest: Option<&Manifest>, args: &DoctorArgs) -> Result<()> {
    let runner = RealCommandRunner;
    let mut tools = Vec::new();
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    let (helm, kustomize, kind) = manifest.map_or_else(
        || ("helm".to_owned(), "kustomize".to_owned(), "kind".to_owned()),
        |manifest| {
            (
                manifest.render.helm.clone(),
                manifest.render.kustomize.clone(),
                manifest.render.kind.clone(),
            )
        },
    );

    for (tool, program) in [
        (Tool::Helm, helm),
        (Tool::Kustomize, kustomize),
        (Tool::Kind, kind),
    ] {
        let status = check_tool(&runner, tool, program).await;
        if !status.ok {
            errors.push(format!("{} is not available", status.name));
        }
        tools.push(status);
    }

    let manifest_status = if let Some(manifest) = manifest {
        let file_validation = manifest.validate_files();
        if let Err(error) = &file_validation {
            errors.push(format!("manifest paths: {error}"));
        }
        Some(ManifestStatus {
            path: manifest.path.clone(),
            suite: manifest.project.name.clone(),
            apps: manifest.apps.len(),
            projects: manifest.projects.len(),
            namespaces: manifest.namespaces.len(),
            valid: file_validation.is_ok(),
            error: file_validation.err().map(|error| error.to_string()),
        })
    } else {
        if args.require_config {
            errors.push("manifest astrarium.toml does not exist (pass --config)".to_owned());
        } else {
            warnings.push(
                "no astrarium.toml found; only tools were checked (pass --require-config to fail)"
                    .to_owned(),
            );
        }
        None
    };

    if which::which("docker").is_err() {
        warnings.push(
            "docker is not on PATH; kind cannot create nodes without a container runtime"
                .to_owned(),
        );
    }

    let services = if args.skip_services {
        Vec::new()
    } else if let Some(manifest) = manifest {
        check_services(manifest, &mut warnings).await
    } else {
        Vec::new()
    };

    let report = DoctorReport {
        ok: errors.is_empty(),
        tools,
        manifest: manifest_status,
        services,
        config_path: manifest
            .and_then(|manifest| manifest.path.clone())
            .unwrap_or_else(|| PathBuf::from("astrarium.toml")),
        warnings,
        errors,
    };

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).into_diagnostic()?
        );
    } else {
        print_human(&report);
    }

    if report.ok {
        Ok(())
    } else {
        Err(miette::miette!(report.errors.join("; ")))
    }
}
