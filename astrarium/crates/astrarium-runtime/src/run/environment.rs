//! Cluster creation and Argo CD environment setup.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use tracing::{info, warn};

use astrarium_kube::argocd::install_argo_cd;
use astrarium_kube::cluster::{ClusterHandle, ClusterOptions, ClusterOverrides, KindCluster};
use astrarium_kube::kube::KubeClient;
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan::Plan;
use astrarium_toolchain::command::CommandRunner;

use super::cold_start::prepare_cold_start_apps;
use super::error::RunError;
use super::options::RunOptions;

/// The kind cluster, its handle and Kubernetes client prepared for a run.
pub(super) struct Environment {
    /// The kind cluster lifecycle handle.
    pub(super) cluster: KindCluster<Arc<dyn CommandRunner>>,
    /// The created or reused cluster handle.
    pub(super) handle: ClusterHandle,
    /// The Kubernetes API client for the cluster.
    pub(super) kube: KubeClient,
}

/// Creates the kind cluster, installs Argo CD and prepares cold-start apps.
pub(super) async fn create_environment(
    manifest: &Manifest,
    plan: &Plan,
    options: &RunOptions,
    runner: Arc<dyn CommandRunner>,
    clock: &dyn Clock,
    work_dir: &Path,
) -> Result<Environment, RunError> {
    fs::create_dir_all(work_dir).map_err(|source| RunError::io(work_dir, source))?;
    let cluster_options = ClusterOptions::from_manifest(
        manifest,
        ClusterOverrides {
            reuse: Some(options.cluster.reuse()),
            ..ClusterOverrides::default()
        },
    )?;

    let cluster = KindCluster::new(runner.clone());
    let handle = cluster.create_cluster(cluster_options).await?;

    info!(
        cluster = %handle.name,
        kubeconfig = %handle.kubeconfig.display(),
        "cluster is ready"
    );

    let kube = KubeClient::from_kubeconfig(&handle.kubeconfig).await?;

    if let Err(error) = install_argo_cd(runner.as_ref(), &kube, manifest, clock).await {
        warn!(%error, "Argo CD installation failed; keeping the cluster");
        return Err(error.into());
    }

    if let Err(error) = prepare_cold_start_apps(manifest, plan, &handle, &kube, clock).await {
        warn!(%error, "cold-start preparation failed; keeping the cluster");
        return Err(error);
    }

    Ok(Environment {
        cluster,
        handle,
        kube,
    })
}
