//! Upgrade suite orchestration.

use std::sync::Arc;
use std::time::Instant;

use tracing::info;

use astrarium_kube::cluster::KindCluster;
use astrarium_kube::kube::KubeClient;
use astrarium_suite::AppName;
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::{AppSpec, Manifest, RendererKind, UpgradeSpec};
use astrarium_suite::plan::Plan;
use astrarium_toolchain::command::CommandRunner;

use crate::run;
use crate::run::{ClusterMode, RunOptions, RunReport};

use super::error::UpgradeError;
use super::names;
use super::options::UpgradeOptions;
use super::report::UpgradeReport;
use super::rollout;
use super::rollout::Rollout;

/// Deploys the planned apps, then runs the upgrade test for `target`.
///
/// The cluster is kept on failure so the rollout namespace and its pods remain
/// available for diagnostics. On success it is deleted unless the cluster mode
/// keeps or reuses it, or `--no-deploy` skipped the normal run.
///
/// # Errors
///
/// Returns [`UpgradeError`] when the prerequisite run, the chart render, a
/// Helm command, the Kubernetes checks, or the cluster cleanup fails.
pub async fn upgrade_suite(
    manifest: &Manifest,
    plan: &Plan,
    target: &AppName,
    options: UpgradeOptions,
    runner: Arc<dyn CommandRunner>,
    clock: Arc<dyn Clock>,
) -> Result<UpgradeReport, UpgradeError> {
    let app = manifest
        .app(target.as_str())
        .ok_or_else(|| UpgradeError::MissingApp(target.to_string()))?;
    let upgrade = configured_upgrade(app)?;

    let run_mode = if options.cluster.reuse() {
        ClusterMode::Reuse
    } else {
        ClusterMode::Keep
    };
    let run_id = options.run_id.clone();
    let run = if options.skip_run {
        RunReport {
            cluster: manifest.cluster.name.clone(),
            apps: Vec::new(),
            kept_cluster: true,
            diagnostics: None,
        }
    } else {
        run::run_suite(
            manifest,
            plan,
            RunOptions {
                cluster: run_mode,
                fast_fail: false,
                skip_image_preflight: false,
                run_id: options.run_id,
            },
            Arc::clone(&runner),
            Arc::clone(&clock),
        )
        .await?
    };
    if options.skip_run {
        let clusters = KindCluster::new(Arc::clone(&runner))
            .list_clusters()
            .await?;
        if !clusters.contains(&manifest.cluster.name) {
            return Err(UpgradeError::Check(format!(
                "refusing to run --no-deploy against a kubeconfig that is not the kind cluster {:?}",
                manifest.cluster.name.as_str()
            )));
        }
    }

    let (rollout_namespace, _) = names::rollout_names(app, &run_id)?;
    info!(
        cluster = %run.cluster,
        app = %app.name,
        namespace = %rollout_namespace.as_str(),
        "starting the in-cluster upgrade test"
    );

    let kubeconfig = manifest.resolve_output_path(&manifest.cluster.kubeconfig)?;
    let kube = KubeClient::from_kubeconfig(&kubeconfig).await?;
    let started = Instant::now();
    let outcome = rollout::perform_upgrade(Rollout {
        manifest,
        app,
        upgrade,
        kube: &kube,
        kubeconfig: &kubeconfig,
        runner: Arc::clone(&runner),
        clock: clock.as_ref(),
        run_id: &run_id,
    })
    .await?;
    let duration = started.elapsed();

    let keep = options.cluster.keeps_cluster() || options.skip_run;
    if !keep {
        KindCluster::new(Arc::clone(&runner))
            .delete_cluster(&manifest.cluster.name)
            .await?;
    }

    Ok(UpgradeReport {
        app: app.name.clone(),
        run,
        namespace: outcome.namespace,
        pod: outcome.pod,
        duration,
    })
}

fn configured_upgrade(app: &AppSpec) -> Result<&UpgradeSpec, UpgradeError> {
    let upgrade = app
        .upgrade
        .as_ref()
        .ok_or_else(|| UpgradeError::NotConfigured {
            app: app.name.clone(),
        })?;
    if !upgrade.enabled {
        return Err(UpgradeError::Disabled {
            app: app.name.clone(),
        });
    }
    if app.renderer != RendererKind::Helm {
        return Err(UpgradeError::NotHelm {
            app: app.name.clone(),
            renderer: app.renderer,
        });
    }
    if upgrade.from_revision.is_some() {
        return Err(UpgradeError::Check(
            "`upgrade.from_revision` is not implemented; use `upgrade.from_values` with the previous values".to_owned(),
        ));
    }
    if upgrade.from_values.is_empty() {
        return Err(UpgradeError::Check(
            "the upgrade test requires at least one `upgrade.from_values` file so the initial deployment differs from the current values".to_owned(),
        ));
    }
    Ok(upgrade)
}
