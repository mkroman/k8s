//! `astrarium plan`.

use std::path::PathBuf;

use astrarium_selection::select;
use astrarium_suite::Manifest;
use astrarium_suite::Revision;
use astrarium_suite::plan::SelectionRequest;
use miette::{IntoDiagnostic, Result};

use crate::cli::PlanArgs;

use super::{app_names, require_manifest};

mod render;

/// Selects the apps affected by a change.
pub(crate) async fn run(manifest: Option<&Manifest>, args: &PlanArgs) -> Result<()> {
    let manifest = require_manifest(manifest, "plan")?;

    let base = args
        .base
        .as_ref()
        .map(|value| Revision::new(value.clone()))
        .transpose()
        .into_diagnostic()?;
    let apps = app_names(&args.apps)?;
    let request = SelectionRequest {
        base,
        head: None,
        previous_results: args.previous_results.clone(),
        apps,
        all: args.all,
    };
    let selected = select(manifest, &request).await.into_diagnostic()?;

    if args.json {
        let value = render::to_json(&selected).into_diagnostic()?;
        println!(
            "{}",
            serde_json::to_string_pretty(&value).into_diagnostic()?
        );
    } else {
        print!("{}", render::summary(&selected));
    }

    if let Some(path) = args
        .github_output
        .clone()
        .or_else(|| environment_path("GITHUB_OUTPUT"))
    {
        render::write_github_output(&selected, path).into_diagnostic()?;
    }
    if let Some(path) = args
        .step_summary
        .clone()
        .or_else(|| environment_path("GITHUB_STEP_SUMMARY"))
    {
        render::append_step_summary(&selected, path).into_diagnostic()?;
    }
    Ok(())
}

fn environment_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
