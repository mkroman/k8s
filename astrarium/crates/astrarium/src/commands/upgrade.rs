//! `astrarium upgrade`.

use astrarium_runtime::upgrade;
use astrarium_runtime::upgrade::UpgradeOptions;
use astrarium_suite::AppName;
use astrarium_suite::Manifest;
use miette::{IntoDiagnostic, Result};

use crate::cli::UpgradeArgs;

use super::suite;
use super::suite::SuiteRun;
use crate::commands;

/// Deploys the app and its prerequisites, then runs the in-cluster upgrade
/// test.
pub(crate) async fn run(manifest: Option<&Manifest>, args: &UpgradeArgs) -> Result<()> {
    use tracing::Instrument as _;

    let manifest = commands::require_manifest(manifest, "upgrade")?;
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
    let request = suite::explicit_selection(vec![app.clone()], false);
    let plan = astrarium_selection::select(manifest, &request)
        .await
        .into_diagnostic()?;
    if plan.apps.is_empty() {
        return Err(miette::miette!("app {app} is not declared in the manifest"));
    }

    let session = SuiteRun::start(manifest);
    let (runner, clock) = suite::dependencies();
    let options = UpgradeOptions {
        cluster: suite::cluster_mode(manifest, &args.cluster),
        skip_run: args.no_deploy,
        run_id: session.run_id().to_owned(),
    };

    let result = upgrade::upgrade_suite(manifest, &plan, &app, options, runner, clock)
        .instrument(session.span().clone())
        .await;

    match result {
        Ok(report) => {
            session.record_success();
            print!("{}", report.summary());
            Ok(())
        }
        Err(error) => Err(session.record_upgrade_error(&error)),
    }
}
