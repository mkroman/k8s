//! Helm invocations for the in-cluster upgrade test.

use std::path::Path;
use std::time::Duration;

use crate::command::{CommandRunner, CommandSpec, Tool};
use crate::manifest::Manifest;

use super::UpgradeError;

/// Runs Helm with `args` against the target cluster's kubeconfig.
pub(super) async fn helm(
    runner: &dyn CommandRunner,
    manifest: &Manifest,
    kubeconfig: &Path,
    timeout: Duration,
    args: impl IntoIterator<Item = String>,
) -> Result<(), UpgradeError> {
    let spec = CommandSpec::with_program(Tool::Helm, &manifest.render.helm)
        .args(args)
        .arg("--kubeconfig")
        .arg(kubeconfig.display().to_string())
        .timeout(timeout);
    runner.run(spec).await?;
    Ok(())
}
