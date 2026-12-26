//! Raw Helm linting and templating without packaging.
//!
//! [`TemplateRenderer`] copies a chart once, builds its dependencies and then
//! runs `helm lint` and `helm template` with different values profiles. It is
//! used by repository validation, which renders profiles without producing
//! packaged charts.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tempfile::{Builder, NamedTempFile};
use tokio::sync::Mutex;

use astrarium_suite::HelmRepositoryUrl;
use astrarium_suite::manifest::HelmRepository;
use astrarium_toolchain::command::{CommandRunner, Tool};

use super::dependencies::{HelmDependencies, helm_spec};
use super::home::HelmHome;
use super::retry::RetryPolicy;
use super::tree;
use crate::chart::ChartMetadata;
use crate::error::RenderError;

/// The default timeout for each Helm command.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);

/// A chart copied to a private temporary directory with dependencies built.
#[derive(Clone, Debug)]
pub struct PreparedChart {
    _temporary: Arc<tempfile::TempDir>,
    path: PathBuf,
}

impl PreparedChart {
    /// Returns the path to the prepared chart copy.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// One raw Helm lint or template invocation.
///
/// [`TemplateRenderer::lint`] uses only the chart, [`TemplateRequest::values_files`]
/// and [`TemplateRequest::inline_values`]; the remaining fields apply to
/// [`TemplateRenderer::render`] only.
#[derive(Clone, Debug, Default)]
pub struct TemplateRequest {
    /// The Helm release name. Used by [`TemplateRenderer::render`]; ignored by
    /// [`TemplateRenderer::lint`].
    pub release_name: String,
    /// The namespace passed to `helm template --namespace`. Used by
    /// [`TemplateRenderer::render`]; ignored by [`TemplateRenderer::lint`].
    pub namespace: String,
    /// Values files passed in order with `-f` to both
    /// [`TemplateRenderer::lint`] and [`TemplateRenderer::render`].
    ///
    /// Absolute paths are passed unchanged. A relative path is resolved
    /// against the prepared chart copy when that file exists there; otherwise
    /// it is passed as-is relative to the process working directory.
    pub values_files: Vec<PathBuf>,
    /// Inline values serialized to a pretty JSON temporary file and passed last
    /// with `-f` to both [`TemplateRenderer::lint`] and
    /// [`TemplateRenderer::render`].
    pub inline_values: Option<serde_json::Value>,
    /// Additional API versions passed to `helm template` with repeated
    /// `--api-versions`; ignored by [`TemplateRenderer::lint`].
    pub api_versions: Vec<String>,
    /// Whether to pass `--include-crds` to `helm template`; ignored by
    /// [`TemplateRenderer::lint`].
    pub include_crds: bool,
    /// Extra trailing arguments passed to `helm template`; ignored by
    /// [`TemplateRenderer::lint`].
    pub extra_args: Vec<String>,
}

/// Raw rendered YAML returned by `helm template`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedManifests {
    /// The raw YAML stream.
    pub raw_yaml: String,
}

/// Runs `helm lint` and `helm template` against prepared chart copies.
pub struct TemplateRenderer {
    runner: Arc<dyn CommandRunner>,
    retry: RetryPolicy,
    home: Option<HelmHome>,
    timeout: Duration,
    helm_program: String,
    repositories: Vec<HelmRepository>,
    registered_repositories: Arc<Mutex<BTreeMap<String, HelmRepositoryUrl>>>,
}

impl fmt::Debug for TemplateRenderer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TemplateRenderer")
            .field("retry", &self.retry)
            .field("home", &self.home)
            .field("timeout", &self.timeout)
            .field("helm_program", &self.helm_program)
            .field("repositories", &self.repositories)
            .finish_non_exhaustive()
    }
}

impl TemplateRenderer {
    /// Creates a renderer that uses the ambient Helm repository configuration.
    #[must_use]
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            runner,
            retry: RetryPolicy::default(),
            home: None,
            timeout: DEFAULT_TIMEOUT,
            helm_program: Tool::Helm.default_program().to_owned(),
            repositories: Vec::new(),
            registered_repositories: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// Uses an isolated Helm repository configuration and cache.
    #[must_use]
    pub fn with_home(mut self, home: HelmHome) -> Self {
        self.home = Some(home);
        self
    }

    /// Replaces the retry policy used for repository registration and
    /// `helm dependency build`.
    #[must_use]
    pub const fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// Replaces the timeout for each Helm command.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Replaces the `helm` executable used for every Helm command.
    #[must_use]
    pub fn with_helm_program(mut self, program: impl Into<String>) -> Self {
        self.helm_program = program.into();
        self
    }

    /// Declares Helm repositories registered before dependency builds.
    ///
    /// Duplicate configured repository names with identical URLs are
    /// idempotent and registered once. The same name with a different URL is
    /// rejected during [`Self::prepare_chart`] with
    /// [`RenderError::RepositoryConflict`], which is also returned when a
    /// chart-inferred repository name conflicts with an already registered URL.
    #[must_use]
    pub fn with_repositories(mut self, repositories: Vec<HelmRepository>) -> Self {
        self.repositories = repositories;
        self
    }

    /// Copies `source` into a private temporary directory, registers its
    /// dependency repositories and builds its dependencies.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::Io`] when the chart cannot be copied or the
    /// temporary directory cannot be created, [`RenderError::Chart`] when
    /// `Chart.yaml` is invalid, [`RenderError::RepositoryConflict`] when
    /// configured repositories repeat a name with different URLs or a
    /// repository name conflicts with a different URL in the shared cache, and
    /// [`RenderError::Command`] when repository registration or the dependency
    /// build fails.
    pub async fn prepare_chart(&self, source: &Path) -> Result<PreparedChart, RenderError> {
        validate_configured_repositories(&self.repositories)?;
        let work = Builder::new()
            .prefix("astrarium-template-")
            .tempdir()
            .map_err(|source| RenderError::io(std::env::temp_dir(), source))?;
        let chart_directory = work.path().join("chart");
        tree::copy_directory(source, &chart_directory)?;
        let metadata = ChartMetadata::load(&chart_directory)?;
        let environment = self.environment()?;
        let dependencies = HelmDependencies {
            runner: self.runner.as_ref(),
            retry: &self.retry,
            helm_program: &self.helm_program,
            timeout: self.timeout,
            environment: &environment,
        };
        dependencies
            .register_repositories(
                &metadata,
                &self.repositories,
                Some(self.registered_repositories.as_ref()),
            )
            .await?;
        dependencies.dependency_build(&chart_directory).await?;
        Ok(PreparedChart {
            _temporary: Arc::new(work),
            path: chart_directory,
        })
    }

    /// Lints a prepared chart with the request's values.
    ///
    /// Charts without built dependencies (`charts/` absent) run a single
    /// `helm lint <chart> --with-subcharts [--strict] [-f values...]`.
    /// Charts with built dependencies run two commands:
    ///
    /// 1. `helm lint <chart> --with-subcharts` with the chart's defaults and
    ///    no request values;
    /// 2. `helm lint <chart> [--strict] [-f values...]` without
    ///    `--with-subcharts`.
    ///
    /// The split exists because Helm's `--with-subcharts` mode applies the
    /// parent chart's `-f` values to subchart schemas, which rejects
    /// wrapper-scoped keys. The second command validates the parent chart's
    /// templates and `values.schema.json` against the layered values. The
    /// residual limit is that subchart templates are linted with defaults
    /// only; rendered output with profile values is still validated by
    /// `helm template` and `kubeconform`.
    ///
    /// `--strict` is added only when the prepared chart has a `templates/`
    /// directory, because wrapper charts without templates fail strict linting
    /// with `templates/: directory does not exist`.
    ///
    /// Only the chart and [`TemplateRequest::values_files`] /
    /// [`TemplateRequest::inline_values`] apply to lint; the other request
    /// fields apply to [`Self::render`].
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::Io`] when the Helm home or a temporary values
    /// file cannot be created, [`RenderError::Json`] when inline values cannot
    /// be serialized, and [`RenderError::Command`] when `helm lint` fails.
    pub async fn lint(
        &self,
        prepared: &PreparedChart,
        request: &TemplateRequest,
    ) -> Result<(), RenderError> {
        let environment = self.environment()?;
        let values_files = resolve_values_files(prepared, &request.values_files);
        let inline = write_inline_values(request.inline_values.as_ref())?;
        let has_dependencies = prepared.path.join("charts").is_dir();
        if has_dependencies {
            let command = helm_spec(&self.helm_program, self.timeout, &environment)
                .arg("lint")
                .arg(prepared.path.display().to_string())
                .arg("--with-subcharts");
            self.runner.run(command).await?;
        }
        let mut command = helm_spec(&self.helm_program, self.timeout, &environment)
            .arg("lint")
            .arg(prepared.path.display().to_string());
        if !has_dependencies {
            command = command.arg("--with-subcharts");
        }
        if prepared.path.join("templates").is_dir() {
            command = command.arg("--strict");
        }
        for values in &values_files {
            command = command.arg("-f").arg(values.display().to_string());
        }
        if let Some(file) = &inline {
            command = command.arg("-f").arg(file.path().display().to_string());
        }
        self.runner.run(command).await?;
        Ok(())
    }

    /// Runs `helm template` with all fields of the request and returns raw YAML.
    ///
    /// Values files follow the same resolution rule as [`Self::lint`]:
    /// absolute paths are unchanged, and relative paths are resolved against
    /// the prepared chart copy when present there, otherwise left relative to
    /// the process working directory.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::Io`] when the Helm home or a temporary values
    /// file cannot be created, [`RenderError::Json`] when inline values cannot
    /// be serialized, and [`RenderError::Command`] when `helm template` fails.
    pub async fn render(
        &self,
        prepared: &PreparedChart,
        request: &TemplateRequest,
    ) -> Result<RenderedManifests, RenderError> {
        let environment = self.environment()?;
        let values_files = resolve_values_files(prepared, &request.values_files);
        let inline = write_inline_values(request.inline_values.as_ref())?;
        let mut command = helm_spec(&self.helm_program, self.timeout, &environment)
            .arg("template")
            .arg(&request.release_name)
            .arg(prepared.path.display().to_string())
            .arg("--namespace")
            .arg(&request.namespace);
        if request.include_crds {
            command = command.arg("--include-crds");
        }
        for values in &values_files {
            command = command.arg("-f").arg(values.display().to_string());
        }
        if let Some(file) = &inline {
            command = command.arg("-f").arg(file.path().display().to_string());
        }
        for api_version in &request.api_versions {
            command = command.arg("--api-versions").arg(api_version);
        }
        command = command.args(request.extra_args.iter().cloned());
        let output = self.runner.run(command).await?;
        Ok(RenderedManifests {
            raw_yaml: output.stdout,
        })
    }

    fn environment(&self) -> Result<Vec<(String, String)>, RenderError> {
        self.home
            .as_ref()
            .map_or_else(|| Ok(Vec::new()), HelmHome::environment)
    }
}

fn validate_configured_repositories(repositories: &[HelmRepository]) -> Result<(), RenderError> {
    let mut names: BTreeMap<String, HelmRepositoryUrl> = BTreeMap::new();
    for repository in repositories {
        if let Some(existing_url) = names.get(&repository.name) {
            if existing_url != &repository.url {
                return Err(RenderError::RepositoryConflict {
                    name: repository.name.clone(),
                    registered_url: Box::new(existing_url.clone()),
                    url: Box::new(repository.url.clone()),
                });
            }
        } else {
            names.insert(repository.name.clone(), repository.url.clone());
        }
    }
    Ok(())
}

fn resolve_values_files(prepared: &PreparedChart, values_files: &[PathBuf]) -> Vec<PathBuf> {
    values_files
        .iter()
        .map(|path| {
            if path.is_absolute() {
                return path.clone();
            }
            let from_chart = prepared.path.join(path);
            if from_chart.exists() {
                from_chart
            } else {
                path.clone()
            }
        })
        .collect()
}

fn write_inline_values(
    inline_values: Option<&serde_json::Value>,
) -> Result<Option<NamedTempFile>, RenderError> {
    let Some(value) = inline_values else {
        return Ok(None);
    };
    let file = Builder::new()
        .prefix("astrarium-values-")
        .suffix(".json")
        .tempfile()
        .map_err(|source| RenderError::io(std::env::temp_dir(), source))?;
    let bytes = serde_json::to_vec_pretty(value)?;
    std::fs::write(file.path(), bytes)
        .map_err(|source| RenderError::io(file.path().to_path_buf(), source))?;
    Ok(Some(file))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use sha2::{Digest, Sha256};

    use astrarium_suite::HelmRepositoryUrl;
    use astrarium_suite::manifest::HelmRepository;
    use astrarium_test_support::{FakeCommandRunner, transient_error};
    use astrarium_toolchain::command::{CommandError, CommandOutput, CommandRunner, CommandSpec};

    use super::{TemplateRenderer, TemplateRequest, write_inline_values};
    use crate::RetryPolicy;
    use crate::error::RenderError;
    use crate::helm::HelmHome;

    fn chart(directory: &Path, with_templates: bool, dependency: bool) {
        std::fs::create_dir_all(directory).expect("chart directory");
        if with_templates {
            std::fs::create_dir_all(directory.join("templates")).expect("templates");
            std::fs::write(
                directory.join("templates/configmap.yaml"),
                "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: demo\n",
            )
            .expect("template");
        }
        let dependencies = if dependency {
            "dependencies:\n  - name: dep\n    version: 1.0.0\n    repository: https://charts.example.test\n"
        } else {
            ""
        };
        std::fs::write(
            directory.join("Chart.yaml"),
            format!("apiVersion: v2\nname: demo\nversion: 0.1.0\n{dependencies}"),
        )
        .expect("Chart.yaml");
    }

    fn chart_with_dependency(directory: &Path, repository_url: &str) {
        std::fs::create_dir_all(directory).expect("chart directory");
        std::fs::write(
            directory.join("Chart.yaml"),
            format!(
                "apiVersion: v2\nname: demo\nversion: 0.1.0\ndependencies:\n  - name: dep\n    version: 1.0.0\n    repository: {repository_url}\n"
            ),
        )
        .expect("Chart.yaml");
    }

    fn generated_repository_name(url: &str) -> String {
        use std::fmt::Write as _;

        let digest = Sha256::digest(url.as_bytes());
        let mut suffix = String::with_capacity(16);
        for byte in &digest[..8] {
            let _ = write!(suffix, "{byte:02x}");
        }
        format!("astrarium-{suffix}")
    }

    fn configured_repo(name: &str, url: &str) -> HelmRepository {
        HelmRepository {
            name: name.to_owned(),
            url: HelmRepositoryUrl::new(url).expect("repository URL"),
        }
    }

    fn repo_add_calls(runner: &FakeCommandRunner) -> usize {
        runner
            .calls()
            .iter()
            .filter(|call| {
                call.args.first().is_some_and(|argument| argument == "repo")
                    && call.args.get(1).is_some_and(|argument| argument == "add")
            })
            .count()
    }

    #[tokio::test]
    async fn failed_declared_registration_is_not_cached() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source");
        chart(&source, false, false);
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_error_for("repo", transient_error());
        let renderer = TemplateRenderer::new(runner.clone())
            .with_retry_policy(RetryPolicy::new(1, Duration::ZERO, Duration::ZERO))
            .with_repositories(vec![configured_repo(
                "configured",
                "https://configured.example.test",
            )]);
        let error = renderer
            .prepare_chart(&source)
            .await
            .expect_err("declared repository failure is fatal");
        assert!(matches!(error, RenderError::Command(_)), "{error:?}");
        renderer
            .prepare_chart(&source)
            .await
            .expect("second chart preparation retries repo add");
        assert_eq!(repo_add_calls(&runner), 2);
        renderer
            .prepare_chart(&source)
            .await
            .expect("successful repository registration is cached");
        assert_eq!(repo_add_calls(&runner), 2);
    }

    #[tokio::test]
    async fn failed_inferred_registration_warns_continues_and_is_not_cached() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source");
        chart_with_dependency(&source, "https://charts.example.test");
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_error_for("repo", transient_error());
        let renderer = TemplateRenderer::new(runner.clone()).with_retry_policy(RetryPolicy::new(
            1,
            Duration::ZERO,
            Duration::ZERO,
        ));
        renderer
            .prepare_chart(&source)
            .await
            .expect("inferred repository failure warns and continues");
        assert_eq!(repo_add_calls(&runner), 1);
        renderer
            .prepare_chart(&source)
            .await
            .expect("second chart preparation retries inferred repo add");
        assert_eq!(repo_add_calls(&runner), 2);
        renderer
            .prepare_chart(&source)
            .await
            .expect("successful inferred registration is cached");
        assert_eq!(repo_add_calls(&runner), 2);
    }

    struct CancellingRepoRunner {
        repo_calls: AtomicUsize,
        started: tokio::sync::Notify,
    }

    #[async_trait]
    impl CommandRunner for CancellingRepoRunner {
        async fn run(&self, spec: CommandSpec) -> Result<CommandOutput, CommandError> {
            if spec.args.first().is_some_and(|argument| argument == "repo") {
                let call = self.repo_calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    self.started.notify_one();
                    std::future::pending::<()>().await;
                }
            }
            Ok(CommandOutput {
                status: std::process::ExitStatus::default(),
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    #[tokio::test]
    async fn cancelled_registration_is_not_cached() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source");
        chart(&source, false, false);
        let runner = Arc::new(CancellingRepoRunner {
            repo_calls: AtomicUsize::new(0),
            started: tokio::sync::Notify::new(),
        });
        let renderer =
            TemplateRenderer::new(runner.clone()).with_repositories(vec![configured_repo(
                "configured",
                "https://configured.example.test",
            )]);
        let mut first = Box::pin(renderer.prepare_chart(&source));
        tokio::select! {
            result = &mut first => panic!("unexpected preparation result: {result:?}"),
            () = runner.started.notified() => {
                drop(first);
            }
        }
        renderer
            .prepare_chart(&source)
            .await
            .expect("retry after cancellation succeeds");
        assert_eq!(runner.repo_calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn duplicate_configured_repo_names_must_have_the_same_url() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source");
        chart(&source, false, false);
        let runner = Arc::new(FakeCommandRunner::new());
        let renderer = TemplateRenderer::new(runner.clone()).with_repositories(vec![
            configured_repo("same", "https://one.example.test"),
            configured_repo("same", "https://two.example.test"),
        ]);
        let error = renderer
            .prepare_chart(&source)
            .await
            .expect_err("conflicting configured repositories");
        assert!(
            matches!(
                error,
                RenderError::RepositoryConflict {
                    ref name,
                    ref registered_url,
                    ref url,
                } if name == "same"
                    && registered_url.as_str() == "https://one.example.test"
                    && url.as_str() == "https://two.example.test"
            ),
            "{error:?}"
        );
        assert_eq!(runner.call_count(), 0);

        let identical = TemplateRenderer::new(runner.clone()).with_repositories(vec![
            configured_repo("same", "https://one.example.test"),
            configured_repo("same", "https://one.example.test"),
        ]);
        identical
            .prepare_chart(&source)
            .await
            .expect("identical configured repositories are idempotent");
        assert_eq!(repo_add_calls(&runner), 1);
    }

    #[tokio::test]
    async fn inferred_repository_name_collision_with_configured_url_errors() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source");
        let dependency_url = "https://charts.example.test";
        let colliding_name = generated_repository_name(dependency_url);
        chart_with_dependency(&source, dependency_url);
        let runner = Arc::new(FakeCommandRunner::new());
        let renderer = TemplateRenderer::new(runner).with_repositories(vec![configured_repo(
            &colliding_name,
            "https://other.example.test",
        )]);
        let error = renderer
            .prepare_chart(&source)
            .await
            .expect_err("inferred name collision");
        assert!(
            matches!(
                error,
                RenderError::RepositoryConflict {
                    ref name,
                    ref registered_url,
                    ref url,
                } if name == &colliding_name
                    && registered_url.as_str() == "https://other.example.test"
                    && url.as_str() == dependency_url
            ),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn registers_configured_repo_once_for_two_charts() {
        let directory = tempfile::tempdir().expect("tempdir");
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        chart(&first, false, false);
        chart(&second, false, false);
        let runner = Arc::new(FakeCommandRunner::new());
        let renderer =
            TemplateRenderer::new(runner.clone()).with_repositories(vec![HelmRepository {
                name: "configured".to_owned(),
                url: HelmRepositoryUrl::new("https://configured.example.test")
                    .expect("repository URL"),
            }]);
        renderer
            .prepare_chart(&first)
            .await
            .expect("first prepared");
        renderer
            .prepare_chart(&second)
            .await
            .expect("second prepared");
        let calls = runner.calls();
        let repo_adds = calls
            .iter()
            .filter(|call| {
                call.args.first().is_some_and(|argument| argument == "repo")
                    && call.args.get(1).is_some_and(|argument| argument == "add")
            })
            .count();
        assert_eq!(repo_adds, 1);
        assert_eq!(calls.len(), 3);
    }

    #[tokio::test]
    async fn registers_repositories_once_across_concurrent_chart_preparations() {
        let directory = tempfile::tempdir().expect("tempdir");
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        let third = directory.path().join("third");
        chart_with_dependency(&first, "https://one.example.test");
        chart_with_dependency(&second, "https://two.example.test");
        chart_with_dependency(&third, "https://one.example.test");
        let runner = Arc::new(FakeCommandRunner::new());
        let renderer =
            TemplateRenderer::new(runner.clone()).with_repositories(vec![HelmRepository {
                name: "configured".to_owned(),
                url: HelmRepositoryUrl::new("https://configured.example.test")
                    .expect("repository URL"),
            }]);

        let (first, second, third) = tokio::join!(
            renderer.prepare_chart(&first),
            renderer.prepare_chart(&second),
            renderer.prepare_chart(&third),
        );
        first.expect("first prepared");
        second.expect("second prepared");
        third.expect("third prepared");

        let calls = runner.calls();
        let repo_adds: Vec<_> = calls
            .iter()
            .filter(|call| {
                call.args.first().is_some_and(|argument| argument == "repo")
                    && call.args.get(1).is_some_and(|argument| argument == "add")
            })
            .collect();
        assert_eq!(repo_adds.len(), 3);
        let urls = repo_adds
            .iter()
            .filter_map(|call| call.args.get(3).map(String::as_str))
            .collect::<BTreeSet<_>>();
        assert_eq!(
            urls,
            BTreeSet::from([
                "https://configured.example.test",
                "https://one.example.test",
                "https://two.example.test",
            ])
        );
        let names = repo_adds
            .iter()
            .filter_map(|call| call.args.get(2).map(String::as_str))
            .collect::<BTreeSet<_>>();
        assert!(names.contains("configured"));
        assert_eq!(
            names
                .iter()
                .filter(|name| name.starts_with("astrarium-"))
                .count(),
            2
        );
        let dependency_builds = calls
            .iter()
            .filter(|call| {
                call.args
                    .first()
                    .is_some_and(|argument| argument == "dependency")
                    && call.args.get(1).is_some_and(|argument| argument == "build")
            })
            .count();
        assert_eq!(dependency_builds, 3);
    }

    #[tokio::test]
    async fn prepares_a_private_chart_copy_with_isolated_helm_environment() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source");
        chart(&source, true, true);
        let runner = Arc::new(FakeCommandRunner::new());
        let home = HelmHome::temporary().expect("helm home");
        let home_root = home.root().to_path_buf();
        let renderer = TemplateRenderer::new(runner.clone())
            .with_home(home)
            .with_timeout(Duration::from_secs(42))
            .with_repositories(vec![HelmRepository {
                name: "declared".to_owned(),
                url: HelmRepositoryUrl::new("https://declared.example.test")
                    .expect("repository URL"),
            }]);

        let prepared = renderer.prepare_chart(&source).await.expect("prepared");
        assert_ne!(prepared.path(), source);
        assert!(prepared.path().join("Chart.yaml").is_file());
        assert!(prepared.path().join("templates/configmap.yaml").is_file());

        let calls = runner.calls();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            &calls[0].args[..4],
            ["repo", "add", "declared", "https://declared.example.test"]
        );
        assert_eq!(calls[0].args[4], "--force-update");
        assert_eq!(&calls[1].args[..2], ["repo", "add"]);
        assert!(calls[1].args[2].starts_with("astrarium-"));
        assert_eq!(calls[1].args[3], "https://charts.example.test");
        assert_eq!(calls[1].args[4], "--force-update");
        assert_eq!(calls[2].args[0], "dependency");
        assert_eq!(calls[2].args[1], "build");
        let expected_config = home_root.join("repositories.yaml").display().to_string();
        let expected_cache = home_root.join("repository").display().to_string();
        let expected_helm_cache = home_root.join("cache").display().to_string();
        for call in &calls[..2] {
            assert_eq!(
                call.env.get("HELM_REPOSITORY_CONFIG"),
                Some(&expected_config)
            );
            assert_eq!(call.env.get("HELM_REPOSITORY_CACHE"), Some(&expected_cache));
            assert_eq!(call.env.get("HELM_CACHE_HOME"), Some(&expected_helm_cache));
            assert_eq!(call.timeout, Some(Duration::from_secs(30)));
        }
        assert_eq!(
            calls[2].env.get("HELM_REPOSITORY_CONFIG"),
            Some(&expected_config)
        );
        assert_eq!(
            calls[2].env.get("HELM_REPOSITORY_CACHE"),
            Some(&expected_cache)
        );
        assert_eq!(
            calls[2].env.get("HELM_CACHE_HOME"),
            Some(&expected_helm_cache)
        );
        assert_eq!(calls[2].timeout, Some(Duration::from_secs(42)));

        let prepared_path = prepared.path().to_path_buf();
        drop(prepared);
        assert!(
            !prepared_path.exists(),
            "the prepared chart copy is removed on drop"
        );
    }

    #[tokio::test]
    async fn lint_enables_strict_only_when_templates_directory_exists() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source");
        chart(&source, true, false);
        let absolute_values = directory.path().join("absolute.yaml");
        std::fs::write(&absolute_values, "replicas: 2\n").expect("values");
        let runner = Arc::new(FakeCommandRunner::new());
        let renderer = TemplateRenderer::new(runner.clone());
        let prepared = renderer.prepare_chart(&source).await.expect("prepared");
        std::fs::write(prepared.path().join("relative.yaml"), "enabled: true\n")
            .expect("relative values");
        runner.clear();

        let request = TemplateRequest {
            release_name: "demo".to_owned(),
            namespace: "default".to_owned(),
            values_files: vec![
                absolute_values.clone(),
                Path::new("relative.yaml").to_path_buf(),
                Path::new("missing-relative.yaml").to_path_buf(),
            ],
            inline_values: Some(serde_json::json!({"inline": true, "count": 3})),
            api_versions: Vec::new(),
            include_crds: false,
            extra_args: Vec::new(),
        };
        renderer
            .lint(&prepared, &request)
            .await
            .expect("lint succeeds");
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        let call = &calls[0];
        assert_eq!(call.args[0], "lint");
        assert_eq!(call.args[1], prepared.path().display().to_string());
        assert_eq!(call.args[2], "--with-subcharts");
        assert_eq!(call.args[3], "--strict");
        assert_eq!(call.args[4], "-f");
        assert_eq!(call.args[5], absolute_values.display().to_string());
        assert_eq!(call.args[6], "-f");
        assert_eq!(
            call.args[7],
            prepared.path().join("relative.yaml").display().to_string()
        );
        assert_eq!(call.args[8], "-f");
        assert_eq!(call.args[9], "missing-relative.yaml");
        assert_eq!(call.args[10], "-f");
        assert!(
            Path::new(&call.args[11])
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        );
        assert!(call.env.is_empty());
        assert_eq!(call.timeout, Some(Duration::from_secs(600)));

        let wrapper = directory.path().join("wrapper");
        chart(&wrapper, false, false);
        let prepared = renderer.prepare_chart(&wrapper).await.expect("prepared");
        runner.clear();
        renderer
            .lint(&prepared, &request)
            .await
            .expect("wrapper lint succeeds");
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].args.iter().any(|arg| arg == "--with-subcharts"));
        assert!(!calls[0].args.iter().any(|arg| arg == "--strict"));
    }

    #[tokio::test]
    async fn lint_splits_subchart_and_profile_checks_for_charts_with_dependencies() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source");
        chart(&source, true, false);
        std::fs::create_dir_all(source.join("charts")).expect("charts directory");
        std::fs::write(source.join("charts/dep-1.0.0.tgz"), "placeholder").expect("tgz");
        let absolute_values = directory.path().join("absolute.yaml");
        std::fs::write(&absolute_values, "replicas: 2\n").expect("absolute values");
        let runner = Arc::new(FakeCommandRunner::new());
        let renderer = TemplateRenderer::new(runner.clone());
        let prepared = renderer.prepare_chart(&source).await.expect("prepared");
        std::fs::write(prepared.path().join("relative.yaml"), "enabled: true\n")
            .expect("relative values");
        runner.clear();
        let request = TemplateRequest {
            release_name: "demo".to_owned(),
            namespace: "ignored-by-lint".to_owned(),
            values_files: vec![
                absolute_values.clone(),
                Path::new("relative.yaml").to_path_buf(),
            ],
            inline_values: Some(serde_json::json!({"inline": true})),
            api_versions: vec!["ignored.example/v1".to_owned()],
            include_crds: true,
            extra_args: vec!["--skip-tests".to_owned()],
        };
        renderer
            .lint(&prepared, &request)
            .await
            .expect("lint succeeds");
        let calls = runner.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0].args,
            vec![
                "lint".to_owned(),
                prepared.path().display().to_string(),
                "--with-subcharts".to_owned(),
            ]
        );
        assert_eq!(calls[1].args[0], "lint");
        assert_eq!(calls[1].args[1], prepared.path().display().to_string());
        assert_eq!(calls[1].args[2], "--strict");
        assert_eq!(calls[1].args[3], "-f");
        assert_eq!(calls[1].args[4], absolute_values.display().to_string());
        assert_eq!(calls[1].args[5], "-f");
        assert_eq!(
            calls[1].args[6],
            prepared.path().join("relative.yaml").display().to_string()
        );
        assert_eq!(calls[1].args[7], "-f");
        assert!(
            Path::new(&calls[1].args[8])
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        );
        assert_eq!(calls[1].args.len(), 9);
        assert!(!calls[0].args.iter().any(|arg| arg == "--strict"));
        assert!(!calls[1].args.iter().any(|arg| arg == "--with-subcharts"));
        for call in &calls {
            assert!(!call.args.iter().any(|arg| arg == "demo"));
            assert!(!call.args.iter().any(|arg| arg == "ignored-by-lint"));
            assert!(!call.args.iter().any(|arg| arg == "ignored.example/v1"));
            assert!(!call.args.iter().any(|arg| arg == "--include-crds"));
            assert!(!call.args.iter().any(|arg| arg == "--skip-tests"));
        }

        let wrapper = directory.path().join("wrapper");
        chart(&wrapper, false, false);
        std::fs::create_dir_all(wrapper.join("charts")).expect("charts directory");
        let prepared = renderer.prepare_chart(&wrapper).await.expect("prepared");
        runner.clear();
        renderer
            .lint(&prepared, &request)
            .await
            .expect("wrapper lint succeeds");
        let calls = runner.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].args.iter().any(|arg| arg == "--with-subcharts"));
        assert_eq!(calls[1].args[0], "lint");
        assert_eq!(calls[1].args[1], prepared.path().display().to_string());
        assert!(!calls[1].args.iter().any(|arg| arg == "--strict"));
    }

    #[tokio::test]
    async fn custom_helm_program_is_used_for_all_commands() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source");
        chart(&source, true, false);
        let runner = Arc::new(FakeCommandRunner::new());
        let renderer =
            TemplateRenderer::new(runner.clone()).with_helm_program("/opt/tools/custom-helm");
        let prepared = renderer.prepare_chart(&source).await.expect("prepared");
        let request = TemplateRequest {
            release_name: "demo".to_owned(),
            namespace: "default".to_owned(),
            include_crds: false,
            ..TemplateRequest::default()
        };
        renderer
            .lint(&prepared, &request)
            .await
            .expect("lint succeeds");
        renderer
            .render(&prepared, &request)
            .await
            .expect("render succeeds");
        let calls = runner.calls();
        assert_eq!(calls.len(), 3);
        assert!(calls.iter().all(|call| {
            call.program == "/opt/tools/custom-helm"
                && call.tool() == Some(astrarium_toolchain::command::Tool::Helm)
        }));
    }

    #[tokio::test]
    async fn render_forwards_values_profiles_api_versions_and_extra_args() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source");
        chart(&source, true, false);
        let absolute_values = directory.path().join("base.yaml");
        std::fs::write(&absolute_values, "replicas: 2\n").expect("values");
        let runner = Arc::new(FakeCommandRunner::new());
        let renderer = TemplateRenderer::new(runner.clone());
        let prepared = renderer.prepare_chart(&source).await.expect("prepared");
        std::fs::write(prepared.path().join("overlay.yaml"), "replicas: 3\n")
            .expect("relative values");
        runner.clear();
        runner.push_output_for("template", "apiVersion: v1\nkind: ConfigMap\n");

        let request = TemplateRequest {
            release_name: "demo".to_owned(),
            namespace: "monitoring".to_owned(),
            values_files: vec![
                absolute_values.clone(),
                Path::new("overlay.yaml").to_path_buf(),
            ],
            inline_values: Some(serde_json::json!({"extra": "value"})),
            api_versions: vec![
                "monitoring.coreos.com/v1".to_owned(),
                "example.test/v1".to_owned(),
            ],
            include_crds: true,
            extra_args: vec!["--skip-tests".to_owned(), "--debug".to_owned()],
        };
        let tool_output = renderer
            .render(&prepared, &request)
            .await
            .expect("rendered");
        assert_eq!(tool_output.raw_yaml, "apiVersion: v1\nkind: ConfigMap\n");

        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        let args = &calls[0].args;
        let chart_path = prepared.path().display().to_string();
        assert_eq!(args[0], "template");
        assert_eq!(args[1], "demo");
        assert_eq!(args[2], chart_path);
        assert_eq!(args[3], "--namespace");
        assert_eq!(args[4], "monitoring");
        assert_eq!(args[5], "--include-crds");
        assert_eq!(args[6], "-f");
        assert_eq!(args[7], absolute_values.display().to_string());
        assert_eq!(args[8], "-f");
        assert_eq!(
            args[9],
            prepared.path().join("overlay.yaml").display().to_string()
        );
        assert_eq!(args[10], "-f");
        assert!(
            Path::new(&args[11])
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        );
        assert_eq!(args[12], "--api-versions");
        assert_eq!(args[13], "monitoring.coreos.com/v1");
        assert_eq!(args[14], "--api-versions");
        assert_eq!(args[15], "example.test/v1");
        assert_eq!(args[16], "--skip-tests");
        assert_eq!(args[17], "--debug");
        assert_eq!(args.len(), 18);
        assert!(calls[0].env.is_empty());

        runner.clear();
        let minimal = TemplateRequest {
            release_name: "demo".to_owned(),
            namespace: "default".to_owned(),
            include_crds: false,
            ..TemplateRequest::default()
        };
        renderer
            .render(&prepared, &minimal)
            .await
            .expect("minimal render");
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].args,
            vec![
                "template".to_owned(),
                "demo".to_owned(),
                chart_path,
                "--namespace".to_owned(),
                "default".to_owned(),
            ]
        );
    }

    #[tokio::test]
    async fn prepares_without_home_uses_ambient_helm_environment() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source");
        chart(&source, true, false);
        let runner = Arc::new(FakeCommandRunner::new());
        let renderer = TemplateRenderer::new(runner.clone());
        let prepared = renderer.prepare_chart(&source).await.expect("prepared");
        runner.clear();
        let request = TemplateRequest {
            release_name: "demo".to_owned(),
            namespace: "default".to_owned(),
            include_crds: true,
            ..TemplateRequest::default()
        };
        renderer
            .render(&prepared, &request)
            .await
            .expect("render with ambient environment");
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].env.is_empty());
    }

    #[test]
    fn inline_values_are_written_as_pretty_json() {
        let value = serde_json::json!({"enabled": true, "nested": {"count": 2}});
        let file = write_inline_values(Some(&value))
            .expect("inline values")
            .expect("temp file");
        assert!(file.path().is_file());
        let contents = std::fs::read_to_string(file.path()).expect("inline contents");
        assert_eq!(
            contents,
            serde_json::to_string_pretty(&value).expect("pretty json")
        );
        assert!(write_inline_values(None).expect("no inline").is_none());
    }
}
