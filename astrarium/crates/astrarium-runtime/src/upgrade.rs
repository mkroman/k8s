//! `astrarium upgrade` and the generic in-cluster upgrade test.
//!
//! The command first deploys the app and its prerequisites through the normal
//! Argo CD run path. It then installs the same Helm chart into a disposable
//! `<namespace>-rollout` namespace, upgrades it in place, restarts its pods and
//! verifies that the pod identity changed, a marker written below
//! `upgrade.data_path` survived, and its PersistentVolumeClaims kept their
//! identity and bind state. Finally it uninstalls the release and, unless
//! configured otherwise, checks that the PVCs survived the uninstall.

mod checks;
mod helm;
mod names;
mod rollout;

#[cfg(test)]
mod test_support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;
use tracing::info;

use astrarium_kube::cluster::{ClusterError, KindCluster};
use astrarium_kube::kube::{KubeClient, KubeError};
use astrarium_render::RenderError;
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::{AppSpec, Manifest, ManifestError, RendererKind, UpgradeSpec};
use astrarium_suite::plan::Plan;
use astrarium_suite::types::{AppName, ValueError};
use astrarium_toolchain::command::{CommandError, CommandRunner};

use crate::run::{RunError, RunOptions, RunReport, run_suite};

use names::rollout_names;
use rollout::perform_upgrade;

/// Options for one upgrade run.
#[derive(Clone, Debug)]
pub struct UpgradeOptions {
    /// Keep the cluster after a successful run.
    pub keep_cluster: bool,
    /// Reuse an existing cluster instead of creating one.
    pub reuse_cluster: bool,
    /// Skip the normal suite run and assume the app is already deployed.
    pub skip_run: bool,
    /// The unique run ID, shared with telemetry and diagnostics.
    pub run_id: String,
}

/// The result of an upgrade run.
#[derive(Clone, Debug)]
pub struct UpgradeReport {
    /// The app that was upgraded.
    pub app: AppName,
    /// The normal Argo CD run that established the app and its prerequisites.
    pub run: RunReport,
    /// The disposable namespace used by the upgrade test.
    pub namespace: String,
    /// The replacement pod that became ready after the restart.
    pub pod: String,
    /// How long the in-cluster upgrade test took.
    pub duration: Duration,
}

impl UpgradeReport {
    /// Renders a concise human-readable summary.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut output = self.run.summary();
        output.push_str(&format!(
            "  upgrade {:<20} passed in {:.1}s (namespace {}, pod {})\n",
            self.app.as_str(),
            self.duration.as_secs_f64(),
            self.namespace,
            self.pod
        ));
        output
    }
}

/// An error from the upgrade command.
#[derive(Debug, Error)]
pub enum UpgradeError {
    /// The prerequisite suite run failed.
    #[error(transparent)]
    Run(#[from] RunError),
    /// A Kubernetes API request failed.
    #[error(transparent)]
    Kube(#[from] KubeError),
    /// The chart could not be rendered.
    #[error(transparent)]
    Render(#[from] RenderError),
    /// Helm failed.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// The cluster could not be deleted.
    #[error(transparent)]
    Cluster(#[from] ClusterError),
    /// The manifest could not be resolved.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// A manifest value is invalid.
    #[error(transparent)]
    Value(#[from] ValueError),
    /// An app is missing from the manifest.
    #[error("app {0} is not declared in the manifest")]
    MissingApp(String),
    /// The app does not opt into the upgrade test.
    #[error("app {app} has no upgrade test in the manifest")]
    NotConfigured {
        /// The app name.
        app: AppName,
    },
    /// The app's upgrade test is disabled.
    #[error("app {app} upgrade test is disabled")]
    Disabled {
        /// The app name.
        app: AppName,
    },
    /// The generic test only supports Helm charts.
    #[error("app {app} upgrade test requires a Helm chart, not {renderer:?}")]
    NotHelm {
        /// The app name.
        app: AppName,
        /// The configured renderer.
        renderer: RendererKind,
    },
    /// A check failed.
    #[error("{0}")]
    Check(String),
    /// A filesystem operation failed.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
}

impl UpgradeError {
    fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}

/// Deploys the planned apps, then runs the upgrade test for `target`.
///
/// The cluster is kept on failure so the rollout namespace and its pods remain
/// available for diagnostics. On success it is deleted unless
/// `options.keep_cluster` is set, the cluster was reused, or the manifest keeps
/// it.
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

    let reused = options.reuse_cluster || manifest.cluster.reuse;
    let run_id = options.run_id.clone();
    let run = if options.skip_run {
        RunReport {
            cluster: manifest.cluster.name.clone(),
            apps: Vec::new(),
            kept_cluster: true,
            diagnostics: None,
        }
    } else {
        run_suite(
            manifest,
            plan,
            RunOptions {
                keep_cluster: true,
                reuse_cluster: reused,
                fast_fail: false,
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

    let (rollout_namespace, _) = rollout_names(app, &run_id)?;
    info!(
        cluster = %run.cluster,
        app = %app.name,
        namespace = %rollout_namespace.as_str(),
        "starting the in-cluster upgrade test"
    );

    let kubeconfig = manifest.resolve_output_path(&manifest.cluster.kubeconfig)?;
    let kube = KubeClient::from_kubeconfig(&kubeconfig).await?;
    let started = std::time::Instant::now();
    let outcome = perform_upgrade(
        manifest,
        app,
        upgrade,
        &kube,
        &kubeconfig,
        Arc::clone(&runner),
        clock.as_ref(),
        &run_id,
    )
    .await?;
    let duration = started.elapsed();

    let keep_cluster = options.keep_cluster || manifest.cluster.keep || reused || options.skip_run;
    if !keep_cluster {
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
