//! `astrarium run`.

use std::sync::Arc;

use astrarium_observability::telemetry::{RunResult, RunSpan, new_run_id};
use astrarium_runtime::run::{ClusterMode, RunOptions, run_suite};
use astrarium_selection::select;
use astrarium_suite::AppName;
use astrarium_suite::Manifest;
use astrarium_suite::clock::{Clock, SystemClock};
use astrarium_suite::plan::SelectionRequest;
use astrarium_toolchain::command::{CommandRunner, RealCommandRunner};
use miette::{IntoDiagnostic, Result};
use tracing::Instrument as _;

use crate::cli::RunArgs;

use super::telemetry::run_error_type;

/// Runs the selected apps.
pub(crate) async fn run(manifest: Option<&Manifest>, args: &RunArgs) -> Result<()> {
    let manifest = manifest.ok_or_else(|| miette::miette!("a manifest is required for `run`"))?;
    if !args.all && args.apps.is_empty() {
        return Err(miette::miette!("select apps with --all or --app"));
    }

    let apps = args
        .apps
        .iter()
        .map(|name| AppName::new(name.clone()).into_diagnostic())
        .collect::<Result<Vec<_>>>()?;
    let request = SelectionRequest {
        base: None,
        head: None,
        previous_results: None,
        apps,
        all: args.all,
    };
    let plan = select(manifest, &request).await.into_diagnostic()?;
    if plan.apps.is_empty() {
        println!("No apps selected.");
        return Ok(());
    }

    let run_id = new_run_id();
    let span = RunSpan::start(&manifest.project.name, &run_id);
    let runner: Arc<dyn CommandRunner> = Arc::new(RealCommandRunner);
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let options = RunOptions {
        cluster: ClusterMode::new(
            args.keep_cluster || manifest.cluster.keep,
            args.reuse_cluster || manifest.cluster.reuse,
        ),
        fast_fail: args.fast_fail,
        run_id: run_id.clone(),
    };

    let result = run_suite(manifest, &plan, options, runner, clock)
        .instrument(span.span().clone())
        .await;

    match result {
        Ok(report) => {
            span.record_result(RunResult::Success);
            print!("{}", report.summary());
            Ok(())
        }
        Err(error) => {
            span.record_error(run_error_type(&error));
            span.record_result(RunResult::Error);
            Err(miette::miette!("{error}"))
        }
    }
}
