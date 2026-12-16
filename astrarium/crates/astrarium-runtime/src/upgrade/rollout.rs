//! The disposable Helm rollout behind the generic in-cluster upgrade test.
//!
//! A rollout installs the chart with the pinned previous values, restarts it
//! with the current values and checks the result through [`super::checks`].
//! [`super::names`] derives the namespace, release and marker names, and
//! [`super::helm`] runs Helm against the target cluster.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};

use astrarium_kube::kube::{
    DEFAULT_EXEC_TIMEOUT, DeleteOptions, ExecOutput, ExecRequest, KubeApi, NAMESPACE, ResourceKey,
};
use astrarium_render::{ChartRenderer, HelmHome, HelmRenderer, RenderRequest};
use astrarium_suite::NamespaceName;
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::{AppSpec, Manifest, UpgradeSecurityProfile, UpgradeSpec};
use astrarium_suite::poll::Poll;
use astrarium_toolchain::command::CommandRunner;

use super::checks::{
    check_restricted, container_name, pvc_snapshot, wait_for_ready_pod, wait_for_replacement_pod,
};
use super::error::UpgradeError;
use super::helm::helm;
use super::names::{disable_e2e, marker_path, rollout_names, write_values};

/// The namespace and replacement pod of a completed upgrade rollout.
#[derive(Debug)]
pub(super) struct UpgradeOutcome {
    /// The disposable namespace the release lived in.
    pub(super) namespace: String,
    /// The replacement pod that became ready after the upgrade.
    pub(super) pod: String,
}

/// Inputs and dependencies for one disposable Helm upgrade rollout.
pub(super) struct Rollout<'a> {
    /// The manifest that declares the app and resolves its paths.
    pub(super) manifest: &'a Manifest,
    /// The app whose chart is installed and upgraded.
    pub(super) app: &'a AppSpec,
    /// The upgrade test configuration for the app.
    pub(super) upgrade: &'a UpgradeSpec,
    /// The Kubernetes API client for the rollout namespace.
    pub(super) kube: &'a dyn KubeApi,
    /// The kubeconfig passed to Helm.
    pub(super) kubeconfig: &'a Path,
    /// The command runner used for Helm and rendering.
    pub(super) runner: Arc<dyn CommandRunner>,
    /// The clock used for timeouts and polling.
    pub(super) clock: &'a dyn Clock,
    /// The run identifier that scopes the rollout namespace and release.
    pub(super) run_id: &'a str,
}

/// Namespace, release, timeout and pod selector derived for one rollout.
struct RolloutTarget {
    namespace: String,
    release: String,
    timeout: Duration,
    selector: String,
}

/// Installs, upgrades and uninstalls the chart in a disposable namespace.
///
/// # Errors
///
/// Returns [`UpgradeError`] when deriving the rollout names, rendering the
/// charts, running Helm, or checking the rollout pods and PVCs fails.
pub(super) async fn perform_upgrade(rollout: Rollout<'_>) -> Result<UpgradeOutcome, UpgradeError> {
    let target = rollout.target()?;

    // Start from a clean rollout namespace. A previous failed attempt may
    // still own the Helm release name, and leftover PVCs would invalidate the
    // retention check.
    if helm(
        rollout.runner.as_ref(),
        rollout.manifest,
        rollout.kubeconfig,
        target.timeout,
        [
            "uninstall",
            &target.release,
            "--namespace",
            &target.namespace,
            "--wait",
            "--timeout",
            &format!("{}s", target.timeout.as_secs()),
        ]
        .map(str::to_owned),
    )
    .await
    .is_err()
    {
        info!(release = %target.release, namespace = %target.namespace, "no previous rollout release to remove");
    }
    delete_namespace(
        rollout.kube,
        &target.namespace,
        target.timeout,
        rollout.clock,
    )
    .await?;

    let prepared = rollout.prepare(&target).await?;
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

/// The rendered charts and values files for one rollout.
struct PreparedRollout {
    _work: tempfile::TempDir,
    chart: String,
    baseline_values_path: PathBuf,
    current_values_path: PathBuf,
}

/// The state captured after the baseline release became ready.
struct BaselineState {
    container: String,
    pod_uid: String,
    before_pvcs: BTreeMap<String, String>,
}

impl Rollout<'_> {
    /// Derives the rollout namespace, release, timeout and pod selector.
    fn target(&self) -> Result<RolloutTarget, UpgradeError> {
        let (namespace, release) = rollout_names(self.app, self.run_id)?;
        let timeout = Duration::from_secs(self.upgrade.timeout_seconds.max(1));
        let selector = format!("app.kubernetes.io/instance={release}");
        Ok(RolloutTarget {
            namespace: namespace.as_str().to_owned(),
            release,
            timeout,
            selector,
        })
    }

    /// Renders the pinned baseline and the current chart.
    async fn prepare(&self, target: &RolloutTarget) -> Result<PreparedRollout, UpgradeError> {
        let work = tempfile::Builder::new()
            .prefix("astrarium-upgrade-")
            .tempdir()
            .map_err(|source| UpgradeError::io(std::env::temp_dir(), source))?;
        let output_dir = work.path().join("charts");
        let base_request = RenderRequest::from_manifest(self.manifest, self.app, output_dir)?;
        let mut baseline_request = base_request.clone();
        baseline_request.namespace = NamespaceName::new(target.namespace.clone())?;
        baseline_request.release_name = target.release.clone();
        baseline_request.values.inline_values =
            disable_e2e(baseline_request.values.inline_values.clone());
        baseline_request.values.values_files.extend(
            self.upgrade
                .from_values
                .iter()
                .map(|path| self.manifest.resolve_path(&self.app.source.join(path)))
                .collect::<Result<Vec<_>, _>>()?,
        );

        let mut current_request = base_request;
        current_request.namespace = NamespaceName::new(target.namespace.clone())?;
        current_request.release_name = target.release.clone();
        current_request.values.inline_values = disable_e2e(current_request.values.inline_values);

        let renderer = HelmRenderer::new(Arc::clone(&self.runner))
            .with_home(HelmHome::temporary_in(work.path())?);
        let baseline = renderer.render(baseline_request).await?;
        let current = renderer.render(current_request).await?;
        if baseline.content_hash == current.content_hash {
            return Err(UpgradeError::Check(
                "upgrade.from_values did not change the rendered chart or values; the test would not exercise an upgrade".to_owned(),
            ));
        }

        let baseline_values_path = work.path().join("values-baseline.json");
        let current_values_path = work.path().join("values-current.json");
        write_values(&baseline_values_path, &baseline.values)?;
        write_values(&current_values_path, &current.values)?;

        Ok(PreparedRollout {
            _work: work,
            chart: current.chart_path.display().to_string(),
            baseline_values_path,
            current_values_path,
        })
    }

    /// Installs the baseline release and captures its pod and PVC state.
    async fn install_baseline(
        &self,
        target: &RolloutTarget,
        prepared: &PreparedRollout,
    ) -> Result<BaselineState, UpgradeError> {
        helm(
            self.runner.as_ref(),
            self.manifest,
            self.kubeconfig,
            target.timeout,
            [
                "install",
                &target.release,
                &prepared.chart,
                "--namespace",
                &target.namespace,
                "--create-namespace",
                "--wait",
                "--timeout",
                &format!("{}s", target.timeout.as_secs()),
                "--values",
                &prepared.baseline_values_path.display().to_string(),
            ]
            .map(str::to_owned),
        )
        .await?;

        let pod = wait_for_ready_pod(
            self.kube,
            &target.namespace,
            &target.selector,
            target.timeout,
            self.clock,
        )
        .await?;
        let container = container_name(&pod, self.upgrade.container.as_deref())?;
        if self.upgrade.security_profile == UpgradeSecurityProfile::Restricted {
            check_restricted(&pod, &container)?;
        }
        let before_pvcs = pvc_snapshot(self.kube, &target.namespace).await?;
        let pod_uid = pod.metadata.uid.clone().unwrap_or_default();
        let pod_name = pod
            .metadata
            .name
            .clone()
            .ok_or_else(|| UpgradeError::Check("the ready pod has no name".to_owned()))?;

        if let Some(data_path) = &self.upgrade.data_path {
            write_marker(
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
        helm(
            self.runner.as_ref(),
            self.manifest,
            self.kubeconfig,
            target.timeout,
            [
                "upgrade",
                &target.release,
                &prepared.chart,
                "--namespace",
                &target.namespace,
                "--wait",
                "--timeout",
                &format!("{}s", target.timeout.as_secs()),
                "--values",
                &prepared.current_values_path.display().to_string(),
            ]
            .map(str::to_owned),
        )
        .await?;

        let replacement = wait_for_replacement_pod(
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
            verify_marker(
                self.kube,
                &target.namespace,
                &replacement_name,
                &baseline.container,
                data_path,
            )
            .await?;
        }

        let after_pvcs = pvc_snapshot(self.kube, &target.namespace).await?;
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
        helm(
            self.runner.as_ref(),
            self.manifest,
            self.kubeconfig,
            target.timeout,
            [
                "uninstall",
                &target.release,
                "--namespace",
                &target.namespace,
                "--wait",
                "--timeout",
                &format!("{}s", target.timeout.as_secs()),
            ]
            .map(str::to_owned),
        )
        .await?;

        if self.upgrade.verify_pvc_retention && !baseline.before_pvcs.is_empty() {
            let retained = pvc_snapshot(self.kube, &target.namespace).await?;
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

/// Executes `command` in the rollout pod's container.
async fn exec_in_pod(
    kube: &dyn KubeApi,
    namespace: &str,
    pod: &str,
    container: &str,
    command: Vec<String>,
) -> Result<ExecOutput, UpgradeError> {
    let output = kube
        .exec(ExecRequest {
            namespace: namespace.to_owned(),
            pod: pod.to_owned(),
            container: Some(container.to_owned()),
            command,
            timeout: DEFAULT_EXEC_TIMEOUT,
        })
        .await?;
    Ok(output)
}

/// Writes the persistence marker into a rollout pod.
async fn write_marker(
    kube: &dyn KubeApi,
    namespace: &str,
    pod: &str,
    container: &str,
    data_path: &str,
) -> Result<(), UpgradeError> {
    let marker = marker_path(data_path);
    let output = exec_in_pod(
        kube,
        namespace,
        pod,
        container,
        vec![
            "/bin/sh".to_owned(),
            "-ec".to_owned(),
            format!("printf '%s' e2e-rollout > '{marker}'"),
        ],
    )
    .await?;
    if !output.success {
        return Err(UpgradeError::Check(format!(
            "could not write the rollout marker below {data_path}: {}",
            output.stderr.trim()
        )));
    }
    Ok(())
}

/// Verifies that the persistence marker survived the rollout.
async fn verify_marker(
    kube: &dyn KubeApi,
    namespace: &str,
    pod: &str,
    container: &str,
    data_path: &str,
) -> Result<(), UpgradeError> {
    let marker = marker_path(data_path);
    let output = exec_in_pod(
        kube,
        namespace,
        pod,
        container,
        vec!["cat".to_owned(), marker],
    )
    .await?;
    if !output.success || output.stdout.trim() != "e2e-rollout" {
        return Err(UpgradeError::Check(format!(
            "the data marker did not survive the rollout (got {:?})",
            output.stdout.trim()
        )));
    }
    Ok(())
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
    // Kubernetes API errors propagate immediately; `Poll::until` would retry
    // them until the deadline.
    loop {
        if kube.get(key.clone()).await?.is_none() {
            return Ok(());
        }
        if poll.expired() {
            return Err(UpgradeError::Check(format!(
                "namespace {namespace} did not disappear within {}s",
                timeout.as_secs()
            )));
        }
        poll.sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use crate::upgrade::test_support::{fake_kube, manifest, pod, pvc, run_upgrade};
    use astrarium_kube::kube::POD;

    #[test]
    fn upgrade_checks_pod_marker_and_pvc_retention() {
        let (_directory, manifest) = manifest();
        let pvcs = vec![vec![pvc("data-demo-0", "pvc-1", "Bound")]; 3];
        let kube = fake_kube(
            vec![vec![pod("pod-1", true)], vec![pod("pod-2", true)]],
            pvcs,
        )
        .with_marker("e2e-rollout");

        let outcome = run_upgrade(&manifest, &kube).expect("upgrade");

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
        let (_directory, manifest) = manifest();
        let pvcs = vec![vec![pvc("data-demo-0", "pvc-1", "Bound")]; 3];
        let kube = fake_kube(
            vec![vec![pod("pod-1", true)], vec![pod("pod-2", true)]],
            pvcs,
        )
        .with_marker("");

        let error = run_upgrade(&manifest, &kube).expect_err("marker must survive");
        assert!(error.to_string().contains("data marker"), "{error}");
    }

    #[test]
    fn upgrade_fails_when_a_pvc_changes() {
        let (_directory, manifest) = manifest();
        let pvcs = vec![
            vec![pvc("data-demo-0", "pvc-1", "Bound")],
            vec![pvc("data-demo-0", "pvc-2", "Bound")],
        ];
        let kube = fake_kube(
            vec![vec![pod("pod-1", true)], vec![pod("pod-2", true)]],
            pvcs,
        )
        .with_marker("e2e-rollout");

        let error = run_upgrade(&manifest, &kube).expect_err("PVC identity must not change");
        assert!(
            error.to_string().contains("PersistentVolumeClaim"),
            "{error}"
        );
    }

    #[test]
    fn upgrade_rejects_an_insecure_pod() {
        let (_directory, manifest) = manifest();
        let mut insecure = pod("pod-1", true);
        insecure.data["spec"]["containers"][0]["securityContext"]["readOnlyRootFilesystem"] =
            serde_json::Value::Bool(false);
        let pvcs = vec![vec![pvc("data-demo-0", "pvc-1", "Bound")]; 3];
        let kube = fake_kube(
            vec![
                vec![insecure],
                vec![pod("pod-1", true)],
                vec![pod("pod-2", true)],
            ],
            pvcs,
        )
        .with_marker("e2e-rollout");

        let error = run_upgrade(&manifest, &kube).expect_err("security profile");
        assert!(error.to_string().contains("restricted"), "{error}");
    }
}
