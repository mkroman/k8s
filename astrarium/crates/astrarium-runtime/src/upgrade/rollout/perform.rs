//! Rollout execution and verification.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};

use astrarium_kube::kube::{DeleteOptions, KubeApi, KubeError, NAMESPACE, ResourceKey};
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::{AppSpec, Manifest, UpgradeSecurityProfile, UpgradeSpec};
use astrarium_suite::poll::Poll;
use astrarium_toolchain::command::CommandRunner;

use super::super::checks;
use super::super::error::UpgradeError;
use super::super::helm::HelmRelease;
use super::super::names;
use super::marker;
use super::prepare;
use super::prepare::PreparedRollout;

/// The namespace and replacement pod of a completed upgrade rollout.
#[derive(Debug)]
pub(in crate::upgrade) struct UpgradeOutcome {
    /// The disposable namespace the release lived in.
    pub(in crate::upgrade) namespace: String,
    /// The replacement pod that became ready after the upgrade.
    pub(in crate::upgrade) pod: String,
}

/// Inputs and dependencies for one disposable Helm upgrade rollout.
pub(in crate::upgrade) struct Rollout<'run> {
    /// The manifest that declares the app and resolves its paths.
    pub(in crate::upgrade) manifest: &'run Manifest,
    /// The app whose chart is installed and upgraded.
    pub(in crate::upgrade) app: &'run AppSpec,
    /// The upgrade test configuration for the app.
    pub(in crate::upgrade) upgrade: &'run UpgradeSpec,
    /// The Kubernetes API client for the rollout namespace.
    pub(in crate::upgrade) kube: &'run dyn KubeApi,
    /// The kubeconfig passed to Helm.
    pub(in crate::upgrade) kubeconfig: &'run Path,
    /// The command runner used for Helm and rendering.
    pub(in crate::upgrade) runner: Arc<dyn CommandRunner>,
    /// The clock used for timeouts and polling.
    pub(in crate::upgrade) clock: &'run dyn Clock,
    /// The run identifier that scopes the rollout namespace and release.
    pub(in crate::upgrade) run_id: &'run str,
}

/// Namespace, release, timeout and pod selector derived for one rollout.
pub(in crate::upgrade) struct RolloutTarget {
    pub(super) namespace: String,
    pub(super) release: String,
    pub(super) timeout: Duration,
    pub(super) selector: String,
}

/// Installs, upgrades and uninstalls the chart in a disposable namespace.
///
/// # Errors
///
/// Returns [`UpgradeError`] when deriving the rollout names, rendering the
/// charts, running Helm, or checking the rollout pods and PVCs fails.
pub(in crate::upgrade) async fn perform_upgrade(
    rollout: Rollout<'_>,
) -> Result<UpgradeOutcome, UpgradeError> {
    let target = rollout.target()?;

    // Start from a clean rollout namespace. A previous failed attempt may
    // still own the Helm release name, and leftover PVCs would invalidate the
    // retention check.
    if rollout.release(&target).uninstall().await.is_err() {
        info!(release = %target.release, namespace = %target.namespace, "no previous rollout release to remove");
    }
    delete_namespace(
        rollout.kube,
        &target.namespace,
        target.timeout,
        rollout.clock,
    )
    .await?;

    let prepared = prepare::prepare(&rollout, &target).await?;
    let baseline = rollout.install_baseline(&target, &prepared).await?;
    let replacement_name = rollout
        .upgrade_and_verify(&target, &prepared, &baseline)
        .await?;
    rollout
        .uninstall_and_verify_retention(&target, &baseline)
        .await?;

    if let Err(error) = delete_namespace(
        rollout.kube,
        &target.namespace,
        target.timeout,
        rollout.clock,
    )
    .await
    {
        warn!(namespace = %target.namespace, %error, "could not delete the rollout namespace");
    }

    Ok(UpgradeOutcome {
        namespace: target.namespace,
        pod: replacement_name,
    })
}

/// The state captured after the baseline release became ready.
struct BaselineState {
    container: String,
    pod_uid: String,
    before_pvcs: BTreeMap<String, String>,
}

impl Rollout<'_> {
    /// Binds Helm release operations to the rollout target.
    fn release<'a>(&'a self, target: &'a RolloutTarget) -> HelmRelease<'a> {
        HelmRelease::new(
            self.runner.as_ref(),
            self.manifest,
            self.kubeconfig,
            target.timeout,
            &target.release,
            &target.namespace,
        )
    }

    /// Derives the rollout namespace, release, timeout and pod selector.
    fn target(&self) -> Result<RolloutTarget, UpgradeError> {
        let (namespace, release) = names::rollout_names(self.app, self.run_id)?;
        let timeout = Duration::from_secs(self.upgrade.timeout_seconds.max(1));
        let selector = format!("app.kubernetes.io/instance={release}");
        Ok(RolloutTarget {
            namespace: namespace.as_str().to_owned(),
            release,
            timeout,
            selector,
        })
    }

    /// Installs the baseline release and captures its pod and PVC state.
    async fn install_baseline(
        &self,
        target: &RolloutTarget,
        prepared: &PreparedRollout,
    ) -> Result<BaselineState, UpgradeError> {
        self.release(target)
            .install(&prepared.chart, &prepared.baseline_values_path)
            .await?;

        let pod = checks::wait_for_ready_pod(
            self.kube,
            &target.namespace,
            &target.selector,
            target.timeout,
            self.clock,
        )
        .await?;
        let container = checks::container_name(&pod, self.upgrade.container.as_deref())?;
        if self.upgrade.security_profile == UpgradeSecurityProfile::Restricted {
            checks::check_restricted(&pod, &container)?;
        }
        let before_pvcs = checks::pvc_snapshot(self.kube, &target.namespace).await?;
        let pod_uid = pod.metadata.uid.clone().unwrap_or_default();
        let pod_name = pod
            .metadata
            .name
            .clone()
            .ok_or_else(|| UpgradeError::Check("the ready pod has no name".to_owned()))?;

        if let Some(data_path) = &self.upgrade.data_path {
            marker::write_marker(
                self.kube,
                &target.namespace,
                &pod_name,
                &container,
                data_path,
            )
            .await?;
        }

        Ok(BaselineState {
            container,
            pod_uid,
            before_pvcs,
        })
    }

    /// Upgrades to the current values and verifies the replacement pod and PVCs.
    async fn upgrade_and_verify(
        &self,
        target: &RolloutTarget,
        prepared: &PreparedRollout,
        baseline: &BaselineState,
    ) -> Result<String, UpgradeError> {
        info!(app = %self.app.name, namespace = %target.namespace, %self.run_id, "upgrading the Helm release");
        self.release(target)
            .upgrade(&prepared.chart, &prepared.current_values_path)
            .await?;

        let replacement = checks::wait_for_replacement_pod(
            self.kube,
            &target.namespace,
            &target.selector,
            &baseline.pod_uid,
            target.timeout,
            self.clock,
        )
        .await?;
        let replacement_name = replacement
            .metadata
            .name
            .clone()
            .ok_or_else(|| UpgradeError::Check("the replacement pod has no name".to_owned()))?;

        if let Some(data_path) = &self.upgrade.data_path {
            marker::verify_marker(
                self.kube,
                &target.namespace,
                &replacement_name,
                &baseline.container,
                data_path,
            )
            .await?;
        }

        let after_pvcs = checks::pvc_snapshot(self.kube, &target.namespace).await?;
        if baseline.before_pvcs != after_pvcs {
            return Err(UpgradeError::Check(format!(
                "PersistentVolumeClaim identity or bind state changed during the rollout: {:?} -> {after_pvcs:?}",
                baseline.before_pvcs
            )));
        }

        Ok(replacement_name)
    }

    /// Uninstalls the release and checks PVC retention when configured.
    async fn uninstall_and_verify_retention(
        &self,
        target: &RolloutTarget,
        baseline: &BaselineState,
    ) -> Result<(), UpgradeError> {
        self.release(target).uninstall().await?;

        if self.upgrade.verify_pvc_retention && !baseline.before_pvcs.is_empty() {
            let retained = checks::pvc_snapshot(self.kube, &target.namespace).await?;
            let missing: Vec<&str> = baseline
                .before_pvcs
                .keys()
                .filter(|name| !retained.contains_key(name.as_str()))
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                return Err(UpgradeError::Check(format!(
                    "helm uninstall deleted PersistentVolumeClaims: {}",
                    missing.join(", ")
                )));
            }
        }

        Ok(())
    }
}

/// Deletes the namespace and waits until it is gone.
async fn delete_namespace(
    kube: &dyn KubeApi,
    namespace: &str,
    timeout: Duration,
    clock: &dyn Clock,
) -> Result<(), UpgradeError> {
    let key = ResourceKey::cluster(NAMESPACE, namespace.to_owned());
    kube.delete(key.clone(), DeleteOptions::default()).await?;
    let poll = Poll::new(clock, timeout);
    match poll
        .until_some(
            Duration::from_secs(2),
            async || -> Result<Option<()>, KubeError> {
                Ok(kube.get(key.clone()).await?.is_none().then_some(()))
            },
        )
        .await?
    {
        Some(()) => Ok(()),
        None => Err(UpgradeError::Check(format!(
            "namespace {namespace} did not disappear within {}s",
            timeout.as_secs()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use astrarium_kube::kube::POD;

    use crate::upgrade::test_support;

    #[test]
    fn upgrade_checks_pod_marker_and_pvc_retention() {
        let (_directory, manifest) = test_support::manifest();
        let pvcs = vec![vec![test_support::pvc("data-demo-0", "pvc-1", "Bound")]; 3];
        let kube = test_support::fake_kube(
            vec![
                vec![test_support::pod("pod-1", true)],
                vec![test_support::pod("pod-2", true)],
            ],
            pvcs,
        )
        .with_marker("e2e-rollout");

        let outcome = test_support::run_upgrade(&manifest, &kube).expect("upgrade");

        assert!(outcome.namespace.starts_with("demo-rollout-"));
        assert_eq!(outcome.pod, "demo-rollout-0");
        assert_eq!(kube.execs().len(), 2);
        assert!(
            !kube.deletes().iter().any(|call| call.key.resource == POD),
            "the normal upgrade must let the StatefulSet replace the pod"
        );
    }

    #[test]
    fn upgrade_fails_when_the_marker_is_lost() {
        let (_directory, manifest) = test_support::manifest();
        let pvcs = vec![vec![test_support::pvc("data-demo-0", "pvc-1", "Bound")]; 3];
        let kube = test_support::fake_kube(
            vec![
                vec![test_support::pod("pod-1", true)],
                vec![test_support::pod("pod-2", true)],
            ],
            pvcs,
        )
        .with_marker("");

        let error = test_support::run_upgrade(&manifest, &kube).expect_err("marker must survive");
        assert!(error.to_string().contains("data marker"), "{error}");
    }

    #[test]
    fn upgrade_fails_when_a_pvc_changes() {
        let (_directory, manifest) = test_support::manifest();
        let pvcs = vec![
            vec![test_support::pvc("data-demo-0", "pvc-1", "Bound")],
            vec![test_support::pvc("data-demo-0", "pvc-2", "Bound")],
        ];
        let kube = test_support::fake_kube(
            vec![
                vec![test_support::pod("pod-1", true)],
                vec![test_support::pod("pod-2", true)],
            ],
            pvcs,
        )
        .with_marker("e2e-rollout");

        let error =
            test_support::run_upgrade(&manifest, &kube).expect_err("PVC identity must not change");
        assert!(
            error.to_string().contains("PersistentVolumeClaim"),
            "{error}"
        );
    }

    #[test]
    fn upgrade_rejects_an_insecure_pod() {
        let (_directory, manifest) = test_support::manifest();
        let mut insecure = test_support::pod("pod-1", true);
        insecure.data["spec"]["containers"][0]["securityContext"]["readOnlyRootFilesystem"] =
            Value::Bool(false);
        let pvcs = vec![vec![test_support::pvc("data-demo-0", "pvc-1", "Bound")]; 3];
        let kube = test_support::fake_kube(
            vec![
                vec![insecure],
                vec![test_support::pod("pod-1", true)],
                vec![test_support::pod("pod-2", true)],
            ],
            pvcs,
        )
        .with_marker("e2e-rollout");

        let error = test_support::run_upgrade(&manifest, &kube).expect_err("security profile");
        assert!(error.to_string().contains("restricted"), "{error}");
    }
}
