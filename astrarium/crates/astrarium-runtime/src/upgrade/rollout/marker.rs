//! Persistence marker helpers executed inside rollout pods.

use astrarium_kube::kube::{DEFAULT_EXEC_TIMEOUT, ExecOutput, ExecRequest, KubeApi};

use crate::upgrade::error::UpgradeError;
use crate::upgrade::names;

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
pub(super) async fn write_marker(
    kube: &dyn KubeApi,
    namespace: &str,
    pod: &str,
    container: &str,
    data_path: &str,
) -> Result<(), UpgradeError> {
    let marker = names::marker_path(data_path);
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
pub(super) async fn verify_marker(
    kube: &dyn KubeApi,
    namespace: &str,
    pod: &str,
    container: &str,
    data_path: &str,
) -> Result<(), UpgradeError> {
    let marker = names::marker_path(data_path);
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
