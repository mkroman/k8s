//! `astrarium upgrade`.

use std::sync::Arc;

use astrarium_observability::telemetry::{RunResult, RunSpan, new_run_id};
use astrarium_runtime::run::ClusterMode;
use astrarium_runtime::upgrade::{UpgradeOptions, upgrade_suite};
use astrarium_selection::select;
use astrarium_suite::AppName;
use astrarium_suite::Manifest;
use astrarium_suite::clock::{Clock, SystemClock};
use astrarium_suite::plan::SelectionRequest;
use astrarium_toolchain::command::{CommandRunner, RealCommandRunner};
use miette::{IntoDiagnostic, Result};
use tracing::Instrument as _;

use crate::cli::UpgradeArgs;

use super::telemetry::upgrade_error_type;

/// Deploys the app and its prerequisites, then runs the in-cluster upgrade
/// test.
pub(crate) async fn run(manifest: Option<&Manifest>, args: &UpgradeArgs) -> Result<()> {
    let manifest =
        manifest.ok_or_else(|| miette::miette!("a manifest is required for `upgrade`"))?;
    let app = AppName::new(args.app.clone()).into_diagnostic()?;
    let Some(app_spec) = manifest.app(app.as_str()) else {
        return Err(miette::miette!("app {app} is not declared in the manifest"));
    };
    match app_spec.upgrade.as_ref() {
        None => {
            println!("App {app} has no upgrade test enabled; nothing to do.");
            return Ok(());
        }
        Some(upgrade) if !upgrade.enabled => {
            println!("App {app} has no upgrade test enabled; nothing to do.");
            return Ok(());
        }
        Some(_) => {}
    }
    let request = SelectionRequest {
        base: None,
        head: None,
        previous_results: None,
        apps: vec![app.clone()],
        all: false,
    };
    let plan = select(manifest, &request).await.into_diagnostic()?;
    if plan.apps.is_empty() {
        return Err(miette::miette!("app {app} is not declared in the manifest"));
    }

    let run_id = new_run_id();
    let span = RunSpan::start(&manifest.project.name, &run_id);
    let runner: Arc<dyn CommandRunner> = Arc::new(RealCommandRunner);
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let options = UpgradeOptions {
        cluster: ClusterMode::new(
            args.keep_cluster || manifest.cluster.keep,
            args.reuse_cluster || manifest.cluster.reuse,
        ),
        skip_run: args.no_deploy,
        run_id: run_id.clone(),
    };

    let result = upgrade_suite(manifest, &plan, &app, options, runner, clock)
        .instrument(span.span().clone())
        .await;

    match result {
        Ok(report) => {
            span.record_result(RunResult::Success);
            print!("{}", report.summary());
            Ok(())
        }
        Err(error) => {
            span.record_error(upgrade_error_type(&error));
            span.record_result(RunResult::Error);
            Err(miette::miette!("{error}"))
        }
    }
}
