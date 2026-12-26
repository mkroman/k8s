//! Shared Helm repository registration and dependency builds.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use tokio::sync::Mutex;
use tracing::{debug, warn};

use astrarium_suite::HelmRepositoryUrl;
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
    ///
    /// When `registered` is provided, repository names are shared across
    /// charts: the lock is held while registering so concurrent chart
    /// preparations do not race duplicate `helm repo add` calls, and a name is
    /// only cached after the command succeeds so failed or cancelled attempts
    /// are retried by later chart preparations. Reusing a name with a
    /// different URL returns [`RenderError::RepositoryConflict`]. Declared
    /// repository failures are fatal; inferred repository failures warn and
    /// continue so the dependency build can decide.
    pub(super) async fn register_repositories(
        &self,
        metadata: &ChartMetadata,
        declared: &[HelmRepository],
        registered: Option<&Mutex<BTreeMap<String, HelmRepositoryUrl>>>,
    ) -> Result<(), RenderError> {
        let repositories = chart::repositories_for_chart(metadata, declared);
        for repository in repositories {
            let is_declared = declared
                .iter()
                .any(|candidate| candidate.url == repository.url);
            if let Some(registered) = registered {
                let mut guard = registered.lock().await;
                if let Some(existing_url) = guard.get(&repository.name) {
                    if existing_url == &repository.url {
                        let url = repository.url.redacted();
                        debug!(
                            repository = %repository.name,
                            url = %url,
                            "skipping already registered Helm repository"
                        );
                        continue;
                    }
                    return Err(RenderError::RepositoryConflict {
                        name: repository.name,
                        registered_url: Box::new(existing_url.clone()),
                        url: Box::new(repository.url),
                    });
                }
                let succeeded = self.register_one(&repository, is_declared).await?;
                if succeeded {
                    guard.insert(repository.name.clone(), repository.url.clone());
                }
                drop(guard);
            } else {
                let _ = self.register_one(&repository, is_declared).await?;
            }
        }
        Ok(())
    }

    async fn register_one(
        &self,
        repository: &HelmRepository,
        is_declared: bool,
    ) -> Result<bool, RenderError> {
        let url = repository.url.redacted();
        debug!(
            repository = %repository.name,
            url = %url,
            "registering Helm repository"
        );
        let command = helm_spec(
            self.helm_program,
            // Repository index downloads are small; do not let a black-holed
            // endpoint consume the full render timeout on every retry.
            self.timeout.min(Duration::from_secs(30)),
            self.environment,
        )
        .arg("repo")
        .arg("add")
        .arg(&repository.name)
        .arg(repository.url.as_str())
        .arg("--force-update");
        match self.retry.run(self.runner, command).await {
            Ok(_) => Ok(true),
            Err(error) if is_declared => Err(error),
            Err(error) => {
                // Helm can still download a direct URL dependency when the
                // repository index cannot be registered; the dependency
                // build below decides whether that was fatal.
                warn!(
                    repository = %repository.name,
                    %error,
                    "could not register inferred Helm repository"
                );
                Ok(false)
            }
        }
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
