//! `astrarium run`.

use astrarium_runtime::run;
use astrarium_runtime::run::RunOptions;
use astrarium_suite::Manifest;
use miette::{IntoDiagnostic, Result};

use crate::cli::RunArgs;

use super::suite;
use super::suite::SuiteRun;
use crate::commands;

/// Runs the selected apps.
pub(crate) async fn run(manifest: Option<&Manifest>, args: &RunArgs) -> Result<()> {
    use tracing::Instrument as _;

    let manifest = commands::require_manifest(manifest, "run")?;
    if !args.all && args.apps.is_empty() {
        return Err(miette::miette!("select apps with --all or --app"));
    }

    let apps = commands::app_names(&args.apps)?;
    let request = suite::explicit_selection(apps, args.all);
    let plan = astrarium_selection::select(manifest, &request)
        .await
        .into_diagnostic()?;
    if plan.apps.is_empty() {
        println!("No apps selected.");
        return Ok(());
    }

    let session = SuiteRun::start(manifest);
    let (runner, clock) = suite::dependencies();
    let options = RunOptions {
        cluster: suite::cluster_mode(manifest, &args.cluster),
        fast_fail: args.fast_fail,
        skip_image_preflight: args.skip_image_preflight,
        run_id: session.run_id().to_owned(),
    };

    let result = run::run_suite(manifest, &plan, options, runner, clock)
        .instrument(session.span().clone())
        .await;

    match result {
        Ok(report) => {
            session.record_success();
            print!("{}", report.summary());
            Ok(())
        }
        Err(error) => Err(session.record_run_error(&error)),
    }
}
