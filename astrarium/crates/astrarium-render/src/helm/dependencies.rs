//! Shared Helm repository registration and dependency builds.

use std::path::Path;
use std::time::Duration;

use tracing::{debug, warn};

use astrarium_suite::manifest::HelmRepository;
use astrarium_toolchain::command::{CommandRunner, CommandSpec, Tool};

use super::retry::RetryPolicy;
use crate::chart;
use crate::chart::ChartMetadata;
use crate::error::RenderError;

/// Builds a Helm command with a timeout and ordered environment overrides.
#[must_use]
pub(crate) fn helm_spec(
    program: &str,
    timeout: Duration,
    environment: &[(String, String)],
) -> CommandSpec {
    let mut command = CommandSpec::with_program(Tool::Helm, program).timeout(timeout);
    for (key, value) in environment {
        command = command.env(key.clone(), value.clone());
    }
    command
}

/// Shared Helm repository registration and dependency build operations.
pub(super) struct HelmDependencies<'a> {
    pub(super) runner: &'a dyn CommandRunner,
    pub(super) retry: &'a RetryPolicy,
    pub(super) helm_program: &'a str,
    pub(super) timeout: Duration,
    pub(super) environment: &'a [(String, String)],
}

impl HelmDependencies<'_> {
    /// Registers repositories required by the chart's HTTP(S) dependencies.
    pub(super) async fn register_repositories(
        &self,
        metadata: &ChartMetadata,
        declared: &[HelmRepository],
    ) -> Result<(), RenderError> {
        let repositories = chart::repositories_for_chart(metadata, declared);
        for repository in repositories {
            let is_declared = declared
                .iter()
                .any(|candidate| candidate.url == repository.url);
            debug!(
                repository = %repository.name,
                url = %repository.url,
                "registering Helm repository"
            );
            let command = helm_spec(
                self.helm_program,
                // Repository index downloads are small; do not let a black-holed
                // endpoint consume the full render timeout on every retry.
                self.timeout.min(Duration::from_secs(30)),
                self.environment,
            )
            .args([
                "repo",
                "add",
                &repository.name,
                &repository.url,
                "--force-update",
            ]);
            match self.retry.run(self.runner, command).await {
                Ok(_) => {}
                Err(error) if is_declared => return Err(error),
                Err(error) => {
                    // Helm can still download a direct URL dependency when the
                    // repository index cannot be registered; the dependency
                    // build below decides whether that was fatal.
                    warn!(
                        repository = %repository.name,
                        %error,
                        "could not register inferred Helm repository"
                    );
                }
            }
        }
        Ok(())
    }

    /// Runs `helm dependency build` with retries for the copied chart.
    pub(super) async fn dependency_build(&self, chart_directory: &Path) -> Result<(), RenderError> {
        let command = helm_spec(self.helm_program, self.timeout, self.environment).args([
            "dependency",
            "build",
            &chart_directory.display().to_string(),
        ]);
        self.retry.run(self.runner, command).await.map(|_| ())
    }
}
