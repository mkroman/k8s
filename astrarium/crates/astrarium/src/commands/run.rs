//! `astrarium run`.

use astrarium_runtime::run::{RunOptions, run_suite};
use astrarium_selection::select;
use astrarium_suite::Manifest;
use miette::{IntoDiagnostic, Result};
use tracing::Instrument as _;

use crate::cli::RunArgs;

use super::suite::{self, SuiteRun};
use super::{app_names, require_manifest};

/// Runs the selected apps.
pub(crate) async fn run(manifest: Option<&Manifest>, args: &RunArgs) -> Result<()> {
    let manifest = require_manifest(manifest, "run")?;
    if !args.all && args.apps.is_empty() {
        return Err(miette::miette!("select apps with --all or --app"));
    }

    let apps = app_names(&args.apps)?;
    let request = suite::explicit_selection(apps, args.all);
    let plan = select(manifest, &request).await.into_diagnostic()?;
    if plan.apps.is_empty() {
        println!("No apps selected.");
        return Ok(());
    }

    let session = SuiteRun::start(manifest);
    let (runner, clock) = suite::dependencies();
    let options = RunOptions {
        cluster: suite::cluster_mode(manifest, &args.cluster),
        fast_fail: args.fast_fail,
        run_id: session.run_id().to_owned(),
    };

    let result = run_suite(manifest, &plan, options, runner, clock)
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
