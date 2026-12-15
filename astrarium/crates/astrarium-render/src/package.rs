//! Shared Helm packaging of rendered charts.

use std::path::{Path, PathBuf};

use astrarium_suite::ChartVersion;
use astrarium_toolchain::command::{CommandRunner, CommandSpec, Tool};

use crate::error::RenderError;
use crate::request::RenderRequest;

/// Packages `chart_directory` into the request's output directory.
///
/// The output directory is created and canonicalized before `helm package`
/// runs. `environment` carries optional Helm environment variables.
///
/// # Errors
///
/// Returns [`RenderError::Io`] when the output directory cannot be created or
/// resolved, or [`RenderError::Command`] when `helm package` fails.
pub(crate) async fn package_chart(
    runner: &dyn CommandRunner,
    request: &RenderRequest,
    chart_directory: &Path,
    chart_name: &str,
    version: &ChartVersion,
    environment: &[(String, String)],
) -> Result<PathBuf, RenderError> {
    std::fs::create_dir_all(&request.output_dir)
        .map_err(|source| RenderError::io(request.output_dir.clone(), source))?;
    let output_dir = std::fs::canonicalize(&request.output_dir)
        .map_err(|source| RenderError::io(request.output_dir.clone(), source))?;

    let mut command = CommandSpec::with_program(Tool::Helm, &request.toolchain.helm_program)
        .args(["package", &chart_directory.display().to_string()])
        .arg("--destination")
        .arg(output_dir.display().to_string())
        .arg("--version")
        .arg(version.to_string())
        .timeout(request.toolchain.timeout);
    for (key, value) in environment {
        command = command.env(key.clone(), value.clone());
    }
    runner.run(command).await?;

    Ok(output_dir.join(format!("{chart_name}-{version}.tgz")))
}
