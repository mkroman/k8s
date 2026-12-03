//! The disposable Helm rollout behind the generic in-cluster upgrade test.
//!
//! A rollout installs the chart with the pinned previous values, restarts it
//! with the current values and checks the result through [`super::checks`].
//! [`super::names`] derives the namespace, release and marker names, and
//! [`super::helm`] runs Helm against the target cluster.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};

use astrarium_kube::kube::{
    DEFAULT_EXEC_TIMEOUT, DeleteOptions, ExecRequest, KubeApi, NAMESPACE, ResourceKey,
};
use astrarium_render::{ChartRenderer, HelmHome, HelmRenderer, RenderRequest};
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::{AppSpec, Manifest, UpgradeSecurityProfile, UpgradeSpec};
use astrarium_suite::poll::Poll;
use astrarium_suite::types::NamespaceName;
use astrarium_toolchain::command::CommandRunner;

use super::UpgradeError;
use super::checks::{
    check_restricted, container_name, pvc_snapshot, wait_for_ready_pod, wait_for_replacement_pod,
};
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

/// Installs, upgrades and uninstalls the chart in a disposable namespace.
#[allow(clippy::too_many_arguments)]
pub(super) async fn perform_upgrade(
    manifest: &Manifest,
    app: &AppSpec,
    upgrade: &UpgradeSpec,
    kube: &dyn KubeApi,
    kubeconfig: &Path,
    runner: Arc<dyn CommandRunner>,
    clock: &dyn Clock,
    run_id: &str,
) -> Result<UpgradeOutcome, UpgradeError> {
    let (namespace, release) = rollout_names(app, run_id)?;
    let namespace = namespace.as_str().to_owned();
    let timeout = Duration::from_secs(upgrade.timeout_seconds.max(1));
    let selector = format!("app.kubernetes.io/instance={release}");

    // Start from a clean rollout namespace. A previous failed attempt may
    // still own the Helm release name, and leftover PVCs would invalidate the
    // retention check.
    if helm(
        runner.as_ref(),
        manifest,
        kubeconfig,
        timeout,
        [
            "uninstall",
            &release,
            "--namespace",
            &namespace,
            "--wait",
            "--timeout",
            &format!("{}s", timeout.as_secs()),
        ]
        .map(str::to_owned),
    )
    .await
    .is_err()
    {
        info!(release = %release, namespace = %namespace, "no previous rollout release to remove");
    }
    delete_namespace(kube, &namespace, timeout, clock).await?;

    let work = tempfile::Builder::new()
        .prefix("astrarium-upgrade-")
        .tempdir()
        .map_err(|source| UpgradeError::io(std::env::temp_dir(), source))?;
    let output_dir = work.path().join("charts");
    let base_request = RenderRequest::from_manifest(manifest, app, output_dir)?;
    let mut baseline_request = base_request.clone();
    baseline_request.namespace = NamespaceName::new(namespace.clone())?;
    baseline_request.release_name = release.clone();
    baseline_request.values.inline_values =
        disable_e2e(baseline_request.values.inline_values.clone());
    baseline_request.values.values_files.extend(
        upgrade
            .from_values
            .iter()
            .map(|path| manifest.resolve_path(&app.source.join(path)))
            .collect::<Result<Vec<_>, _>>()?,
    );

    let mut current_request = base_request;
    current_request.namespace = NamespaceName::new(namespace.clone())?;
    current_request.release_name = release.clone();
    current_request.values.inline_values = disable_e2e(current_request.values.inline_values);

    let renderer = HelmRenderer::new(Arc::clone(&runner)).with_home(HelmHome::temporary()?);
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

    let chart = current.chart_path.display().to_string();
    helm(
        runner.as_ref(),
        manifest,
        kubeconfig,
        timeout,
        [
            "install",
            &release,
            &chart,
            "--namespace",
            &namespace,
            "--create-namespace",
            "--wait",
            "--timeout",
            &format!("{}s", timeout.as_secs()),
            "--values",
            &baseline_values_path.display().to_string(),
        ]
        .map(str::to_owned),
    )
    .await?;

    let pod = wait_for_ready_pod(kube, &namespace, &selector, timeout, clock).await?;
    let container = container_name(&pod, upgrade.container.as_deref())?;
    if upgrade.security_profile == UpgradeSecurityProfile::Restricted {
        check_restricted(&pod, &container)?;
    }
    let before_pvcs = pvc_snapshot(kube, &namespace).await?;
    let pod_uid = pod.metadata.uid.clone().unwrap_or_default();
    let pod_name = pod
        .metadata
        .name
        .clone()
        .ok_or_else(|| UpgradeError::Check("the ready pod has no name".to_owned()))?;

    if let Some(data_path) = &upgrade.data_path {
        let marker = marker_path(data_path);
        let output = kube
            .exec(ExecRequest {
                namespace: namespace.clone(),
                pod: pod_name.clone(),
                container: Some(container.clone()),
                command: vec![
                    "/bin/sh".to_owned(),
                    "-ec".to_owned(),
                    format!("printf '%s' e2e-rollout > '{marker}'"),
                ],
                timeout: DEFAULT_EXEC_TIMEOUT,
            })
            .await?;
        if !output.success {
            return Err(UpgradeError::Check(format!(
                "could not write the rollout marker below {data_path}: {}",
                output.stderr.trim()
            )));
        }
    }

    info!(app = %app.name, namespace = %namespace, %run_id, "upgrading the Helm release");
    helm(
        runner.as_ref(),
        manifest,
        kubeconfig,
        timeout,
        [
            "upgrade",
            &release,
            &chart,
            "--namespace",
            &namespace,
            "--wait",
            "--timeout",
            &format!("{}s", timeout.as_secs()),
            "--values",
            &current_values_path.display().to_string(),
        ]
        .map(str::to_owned),
    )
    .await?;

    let replacement =
        wait_for_replacement_pod(kube, &namespace, &selector, &pod_uid, timeout, clock).await?;
    let replacement_name = replacement
        .metadata
        .name
        .clone()
        .ok_or_else(|| UpgradeError::Check("the replacement pod has no name".to_owned()))?;

    if let Some(data_path) = &upgrade.data_path {
        let marker = marker_path(data_path);
        let output = kube
            .exec(ExecRequest {
                namespace: namespace.clone(),
                pod: replacement_name.clone(),
                container: Some(container.clone()),
                command: vec!["cat".to_owned(), marker],
                timeout: DEFAULT_EXEC_TIMEOUT,
            })
            .await?;
        if !output.success || output.stdout.trim() != "e2e-rollout" {
            return Err(UpgradeError::Check(format!(
                "the data marker did not survive the rollout (got {:?})",
                output.stdout.trim()
            )));
        }
    }

    let after_pvcs = pvc_snapshot(kube, &namespace).await?;
    if before_pvcs != after_pvcs {
        return Err(UpgradeError::Check(format!(
            "PersistentVolumeClaim identity or bind state changed during the rollout: {before_pvcs:?} -> {after_pvcs:?}"
        )));
    }

    helm(
        runner.as_ref(),
        manifest,
        kubeconfig,
        timeout,
        [
            "uninstall",
            &release,
            "--namespace",
            &namespace,
            "--wait",
            "--timeout",
            &format!("{}s", timeout.as_secs()),
        ]
        .map(str::to_owned),
    )
    .await?;

    if upgrade.verify_pvc_retention && !before_pvcs.is_empty() {
        let retained = pvc_snapshot(kube, &namespace).await?;
        let missing: Vec<&str> = before_pvcs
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

    if let Err(error) = delete_namespace(kube, &namespace, timeout, clock).await {
        warn!(namespace = %namespace, %error, "could not delete the rollout namespace");
    }

    Ok(UpgradeOutcome {
        namespace,
        pod: replacement_name,
    })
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
