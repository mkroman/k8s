//! Helm chart and catalogue profile rendering stage.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use astrarium_render::{HelmHome, PreparedChart, TemplateRenderer, TemplateRequest};
use astrarium_toolchain::command::CommandRunner;
use futures::stream::{self, StreamExt};
use tempfile::Builder;
use tracing::debug;

use crate::catalog::{Catalog, CatalogEntry, UpgradeMeta};
use crate::check::StageFilters;
use crate::command::{describe_render_error, kubeconform_failure, kubeconform_spec};
use crate::report::{Finding, Report};
use crate::worktree;

mod release;

pub use release::{ReleaseNameError, is_valid_release_name, release_name_for_chart};

const STAGE: &str = "helm";
const PREPARE_CONCURRENCY: usize = 4;
const RENDER_CONCURRENCY: usize = 8;
const API_VERSION: &str = "monitoring.coreos.com/v1";

/// The rendering profile of one Helm target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Profile {
    /// Chart defaults with no catalogue values.
    Default,
    /// Production catalogue values.
    Prod,
    /// Production values plus shared and chart kind values.
    Kind,
    /// Kind values plus the declared upgrade baseline.
    UpgradeFrom,
}

impl Profile {
    /// Returns the lowercase profile name used in subjects and filenames.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Prod => "prod",
            Self::Kind => "kind",
            Self::UpgradeFrom => "upgrade-from",
        }
    }
}

impl fmt::Display for Profile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One successful Helm render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedUnit {
    /// A human-readable subject such as `app stalwart (prod)`.
    pub subject: String,
    /// The catalogue application name, or `None` for a repository chart.
    pub app: Option<String>,
    /// The rendering profile.
    pub profile: Profile,
    /// The chart directory relative to the repository root.
    pub source_dir: PathBuf,
    /// The Helm release name.
    pub release_name: String,
    /// The configured namespace.
    pub namespace: String,
    /// The raw rendered YAML stream.
    pub raw_yaml: String,
}

/// The result of the Helm rendering stage.
#[derive(Clone, Debug, Default)]
pub struct HelmStageResult {
    /// Findings and check count for the stage.
    pub report: Report,
    /// Every successful Helm render for downstream validation.
    pub rendered: Vec<RenderedUnit>,
    /// Kustomize catalogue entries skipped by this stage.
    pub skipped_kustomize: Vec<String>,
}

struct Job {
    index: usize,
    subject: String,
    app: Option<String>,
    profile: Profile,
    source_dir: PathBuf,
    prepared: PreparedChart,
    request: TemplateRequest,
}

struct JobOutcome {
    index: usize,
    subject: String,
    app: Option<String>,
    profile: Profile,
    source_dir: PathBuf,
    release_name: String,
    namespace: String,
    raw_yaml: Option<String>,
    error: Option<(&'static str, String)>,
}

/// Runs the Helm chart and catalogue profile rendering stage.
pub async fn run(
    root: &Path,
    filters: &StageFilters,
    runner: Arc<dyn CommandRunner>,
) -> HelmStageResult {
    let mut result = HelmStageResult::default();
    let chart_dirs = match discover_chart_directories(root, filters) {
        Ok(chart_dirs) => chart_dirs,
        Err(error) => {
            result.report.add(Finding::new(STAGE, error.to_string()));
            return result;
        }
    };
    let home = match HelmHome::temporary() {
        Ok(home) => home,
        Err(error) => {
            result.report.add(Finding::new(
                STAGE,
                format!(
                    "failed to create isolated Helm home: {}",
                    describe_render_error(&error)
                ),
            ));
            return result;
        }
    };
    let renderer = Arc::new(TemplateRenderer::new(Arc::clone(&runner)).with_home(home));
    let prepared = prepare_all(root, &chart_dirs, &renderer, &mut result.report).await;
    let mut jobs = default_jobs(&prepared, &mut result.report);
    let (mut catalogue_jobs, skipped) =
        catalogue_jobs(root, filters, &prepared, &mut result.report);
    result.skipped_kustomize = skipped;
    jobs.append(&mut catalogue_jobs);
    for (index, job) in jobs.iter_mut().enumerate() {
        job.index = index;
    }

    let temporary = match Builder::new().prefix("repo-check-helm-").tempdir() {
        Ok(temporary) => temporary,
        Err(error) => {
            result.report.add(Finding::new(
                STAGE,
                format!("failed to create temporary directory: {error}"),
            ));
            return result;
        }
    };
    let rendered_dir = temporary.path().join("rendered");
    if let Err(error) = std::fs::create_dir_all(&rendered_dir) {
        result.report.add(Finding::new(
            STAGE,
            format!("failed to create {}: {error}", rendered_dir.display()),
        ));
        return result;
    }

    result.report.checks += jobs.len();
    let outcomes = execute_jobs(&renderer, jobs).await;
    let mappings = record_outcomes(outcomes, &rendered_dir, &mut result);
    run_kubeconform(
        runner.as_ref(),
        &rendered_dir,
        &mappings,
        &mut result.report,
    )
    .await;
    result.report.sort_findings();
    result
}

async fn execute_jobs(renderer: &Arc<TemplateRenderer>, jobs: Vec<Job>) -> Vec<JobOutcome> {
    let outcomes = stream::iter(jobs)
        .map(|job| execute_job(Arc::clone(renderer), job))
        .buffer_unordered(RENDER_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    let mut outcomes = outcomes;
    outcomes.sort_by_key(|outcome| outcome.index);
    outcomes
}

fn record_outcomes(
    outcomes: Vec<JobOutcome>,
    rendered_dir: &Path,
    result: &mut HelmStageResult,
) -> BTreeMap<String, String> {
    let mut mappings = BTreeMap::new();
    for outcome in outcomes {
        if let Some((phase, message)) = outcome.error {
            result.report.add(
                Finding::new(STAGE, format!("helm {phase} failed:\n{message}"))
                    .with_subject(outcome.subject)
                    .with_path(outcome.source_dir),
            );
            continue;
        }
        let Some(raw_yaml) = outcome.raw_yaml else {
            continue;
        };
        let filename = format!(
            "{:03}-{}-{}.yaml",
            outcome.index,
            sanitize_filename(&outcome.release_name),
            outcome.profile.as_str()
        );
        let path = rendered_dir.join(&filename);
        if let Err(error) = std::fs::write(&path, raw_yaml.as_bytes()) {
            result.report.add(
                Finding::new(
                    STAGE,
                    format!("failed to write temporary render {filename}: {error}"),
                )
                .with_subject(outcome.subject.clone())
                .with_path(outcome.source_dir.clone()),
            );
        } else {
            mappings.insert(filename, outcome.subject.clone());
        }
        result.rendered.push(RenderedUnit {
            subject: outcome.subject,
            app: outcome.app,
            profile: outcome.profile,
            source_dir: outcome.source_dir,
            release_name: outcome.release_name,
            namespace: outcome.namespace,
            raw_yaml,
        });
    }
    mappings
}

async fn run_kubeconform(
    runner: &dyn CommandRunner,
    rendered_dir: &Path,
    mappings: &BTreeMap<String, String>,
    report: &mut Report,
) {
    if mappings.is_empty() {
        return;
    }
    let spec = kubeconform_spec(rendered_dir);
    if let Err(error) = runner.run(spec).await {
        let message = kubeconform_failure(&error, rendered_dir, mappings);
        report.add(Finding::new(STAGE, message).with_subject("kubeconform"));
    }
}

fn discover_chart_directories(
    root: &Path,
    filters: &StageFilters,
) -> Result<Vec<PathBuf>, worktree::WorktreeError> {
    let files = worktree::discover_files(root)?;
    let mut directories: Vec<PathBuf> = files
        .into_iter()
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name == std::ffi::OsStr::new("Chart.yaml"))
        })
        .filter_map(|path| path.parent().map(Path::to_path_buf))
        .filter(|directory| worktree::matches_path_filters(root, directory, &filters.paths))
        .collect();
    directories.sort();
    directories.dedup();
    Ok(directories)
}

async fn prepare_all(
    root: &Path,
    chart_dirs: &[PathBuf],
    renderer: &Arc<TemplateRenderer>,
    report: &mut Report,
) -> BTreeMap<PathBuf, PreparedChart> {
    let outcomes = stream::iter(chart_dirs.iter().cloned())
        .map(|chart_dir| {
            let renderer = Arc::clone(renderer);
            let root = root.to_path_buf();
            async move {
                let source = root.join(&chart_dir);
                let prepared = renderer.prepare_chart(&source).await;
                (chart_dir, prepared)
            }
        })
        .buffer_unordered(PREPARE_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    let mut outcomes = outcomes;
    outcomes.sort_by(|left, right| left.0.cmp(&right.0));
    let mut prepared = BTreeMap::new();
    for (chart_dir, outcome) in outcomes {
        match outcome {
            Ok(chart) => {
                prepared.insert(chart_dir, chart);
            }
            Err(error) => {
                report.add(
                    Finding::new(
                        STAGE,
                        format!(
                            "failed to prepare chart:\n{}",
                            describe_render_error(&error)
                        ),
                    )
                    .with_subject(format!("chart {}", display_directory(&chart_dir)))
                    .with_path(chart_yaml_path(&chart_dir)),
                );
            }
        }
    }
    prepared
}

fn default_jobs(prepared: &BTreeMap<PathBuf, PreparedChart>, report: &mut Report) -> Vec<Job> {
    let mut jobs = Vec::new();
    for (chart_dir, chart) in prepared {
        let release_name = match release_name_for_chart(chart_dir) {
            Ok(release_name) => release_name,
            Err(error) => {
                report.add(
                    Finding::new(STAGE, format!("cannot derive Helm release name: {error}"))
                        .with_subject(format!("chart {}", display_directory(chart_dir)))
                        .with_path(chart_yaml_path(chart_dir)),
                );
                continue;
            }
        };
        let request = TemplateRequest {
            release_name,
            namespace: "default".to_owned(),
            values_files: Vec::new(),
            inline_values: None,
            api_versions: api_versions(),
            include_crds: true,
            extra_args: Vec::new(),
        };
        jobs.push(Job {
            index: 0,
            subject: format!("chart {} (default)", display_directory(chart_dir)),
            app: None,
            profile: Profile::Default,
            source_dir: chart_dir.clone(),
            prepared: chart.clone(),
            request,
        });
    }
    jobs
}

fn catalogue_jobs(
    root: &Path,
    filters: &StageFilters,
    prepared: &BTreeMap<PathBuf, PreparedChart>,
    report: &mut Report,
) -> (Vec<Job>, Vec<String>) {
    let Some(entries) = load_catalogue_entries(root, report) else {
        return (Vec::new(), Vec::new());
    };
    validate_app_filters(&entries, filters, report);
    let common_values = root.join("e2e/values-common.yaml");
    let kind_available = common_values.is_file();
    if !entries.is_empty() && !kind_available {
        report.add(
            Finding::new(
                STAGE,
                "e2e/values-common.yaml is missing; kind and upgrade-from profiles were skipped",
            )
            .with_subject("e2e/values-common.yaml")
            .with_path(PathBuf::from("e2e/values-common.yaml")),
        );
    }

    let mut jobs = Vec::new();
    let mut skipped = Vec::new();
    for entry in &entries {
        if !filters.apps.is_empty() && !filters.apps.iter().any(|name| name == &entry.name) {
            continue;
        }
        if !worktree::matches_path_filters(root, &entry.source, &filters.paths) {
            continue;
        }
        let source_root = root.join(&entry.source);
        if !source_root.join("Chart.yaml").is_file() {
            if is_kustomization(&source_root) {
                debug!(
                    app = %entry.name,
                    source = %entry.source.display(),
                    "skipping Kustomize catalogue entry in helm stage"
                );
                skipped.push(entry.name.clone());
                continue;
            }
            report.add(
                Finding::new(
                    STAGE,
                    format!(
                        "source {} is neither a Helm chart nor a Kustomization",
                        entry.source.display()
                    ),
                )
                .with_subject(format!("app {}", entry.name))
                .with_path(entry.source.clone()),
            );
            continue;
        }
        let Some(chart) = prepared.get(&entry.source) else {
            continue;
        };
        entry_jobs(
            entry,
            chart,
            &source_root,
            &common_values,
            kind_available,
            &mut jobs,
            report,
        );
    }
    (jobs, skipped)
}

fn load_catalogue_entries(root: &Path, report: &mut Report) -> Option<Vec<CatalogEntry>> {
    let catalogue_path = root.join("apps/values.yaml");
    let catalog = match Catalog::load(&catalogue_path) {
        Ok(catalog) => catalog,
        Err(error) => {
            report.add(
                Finding::new(STAGE, error.to_string())
                    .with_subject("apps/values.yaml")
                    .with_path(PathBuf::from("apps/values.yaml")),
            );
            return None;
        }
    };
    match catalog.expand() {
        Ok(entries) => Some(entries),
        Err(error) => {
            report.add(
                Finding::new(STAGE, error.to_string())
                    .with_subject("apps/values.yaml")
                    .with_path(PathBuf::from("apps/values.yaml")),
            );
            None
        }
    }
}

fn validate_app_filters(entries: &[CatalogEntry], filters: &StageFilters, report: &mut Report) {
    let known_names = entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect::<BTreeSet<_>>();
    for requested in &filters.apps {
        if !known_names.contains(requested.as_str()) {
            report.add(
                Finding::new(
                    STAGE,
                    format!("no catalogue entry matches --app {requested}"),
                )
                .with_subject(format!("--app {requested}")),
            );
        }
    }
}

fn is_kustomization(source_root: &Path) -> bool {
    source_root.join("kustomization.yaml").is_file()
        || source_root.join("kustomization.yml").is_file()
}

fn entry_jobs(
    entry: &CatalogEntry,
    chart: &PreparedChart,
    source_root: &Path,
    common_values: &Path,
    kind_available: bool,
    jobs: &mut Vec<Job>,
    report: &mut Report,
) {
    let Some(prod_values) = resolve_prod_values(entry, source_root, report) else {
        return;
    };
    jobs.push(profile_job(
        entry,
        Profile::Prod,
        chart,
        prod_values.clone(),
    ));
    if !kind_available {
        return;
    }
    let mut kind_values = Vec::with_capacity(prod_values.len() + 2);
    kind_values.push(common_values.to_path_buf());
    kind_values.extend(prod_values.iter().cloned());
    let kind_file = source_root.join("values-kind.yaml");
    if kind_file.is_file() && !prod_values.iter().any(|existing| existing == &kind_file) {
        kind_values.push(kind_file);
    }
    jobs.push(profile_job(
        entry,
        Profile::Kind,
        chart,
        kind_values.clone(),
    ));
    if let Some(upgrade) = entry.e2e.as_ref().and_then(|e2e| e2e.upgrade.as_ref())
        && upgrade.enabled
        && !upgrade.from_values.is_empty()
        && let Some(upgrade_values) =
            resolve_upgrade_values(entry, source_root, kind_values, upgrade, report)
    {
        jobs.push(profile_job(
            entry,
            Profile::UpgradeFrom,
            chart,
            upgrade_values,
        ));
    }
}

fn resolve_prod_values(
    entry: &CatalogEntry,
    source_root: &Path,
    report: &mut Report,
) -> Option<Vec<PathBuf>> {
    let mut values = Vec::new();
    let mut missing = false;
    for value_file in &entry.helm_value_files {
        let resolved = source_root.join(value_file);
        if resolved.is_file() {
            values.push(resolved);
        } else {
            report.add(
                Finding::new(
                    STAGE,
                    format!("values file {} does not exist", value_file.display()),
                )
                .with_subject(format!("app {} (prod)", entry.name))
                .with_path(entry.source.join(value_file)),
            );
            missing = true;
        }
    }
    if missing { None } else { Some(values) }
}

fn resolve_upgrade_values(
    entry: &CatalogEntry,
    source_root: &Path,
    mut values: Vec<PathBuf>,
    upgrade: &UpgradeMeta,
    report: &mut Report,
) -> Option<Vec<PathBuf>> {
    let mut missing = false;
    for value_file in &upgrade.from_values {
        let resolved = source_root.join(value_file);
        if resolved.is_file() {
            values.push(resolved);
        } else {
            report.add(
                Finding::new(
                    STAGE,
                    format!(
                        "upgrade-from values file {} does not exist",
                        value_file.display()
                    ),
                )
                .with_subject(format!("app {} (upgrade-from)", entry.name))
                .with_path(entry.source.join(value_file)),
            );
            missing = true;
        }
    }
    if missing { None } else { Some(values) }
}

fn profile_job(
    entry: &CatalogEntry,
    profile: Profile,
    chart: &PreparedChart,
    values_files: Vec<PathBuf>,
) -> Job {
    let request = TemplateRequest {
        release_name: entry.name.clone(),
        namespace: entry.namespace.clone(),
        values_files,
        inline_values: None,
        api_versions: api_versions(),
        include_crds: true,
        extra_args: Vec::new(),
    };
    Job {
        index: 0,
        subject: format!("app {} ({})", entry.name, profile.as_str()),
        app: Some(entry.name.clone()),
        profile,
        source_dir: entry.source.clone(),
        prepared: chart.clone(),
        request,
    }
}

async fn execute_job(renderer: Arc<TemplateRenderer>, job: Job) -> JobOutcome {
    let Job {
        index,
        subject,
        app,
        profile,
        source_dir,
        prepared,
        request,
    } = job;
    let release_name = request.release_name.clone();
    let namespace = request.namespace.clone();
    let (raw_yaml, error) = match renderer.lint(&prepared, &request).await {
        Err(error) => (None, Some(("lint", describe_render_error(&error)))),
        Ok(()) => match renderer.render(&prepared, &request).await {
            Ok(manifests) => (Some(manifests.raw_yaml), None),
            Err(error) => (None, Some(("template", describe_render_error(&error)))),
        },
    };
    JobOutcome {
        index,
        subject,
        app,
        profile,
        source_dir,
        release_name,
        namespace,
        raw_yaml,
        error,
    }
}

fn api_versions() -> Vec<String> {
    vec![API_VERSION.to_owned()]
}

fn sanitize_filename(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character
            } else {
                '-'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "chart".to_owned()
    } else {
        sanitized
    }
}

fn display_directory(directory: &Path) -> String {
    if directory.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        directory.display().to_string()
    }
}

fn chart_yaml_path(directory: &Path) -> PathBuf {
    if directory.as_os_str().is_empty() {
        PathBuf::from("Chart.yaml")
    } else {
        directory.join("Chart.yaml")
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::ExitStatus;
    use std::sync::Arc;

    use astrarium_test_support::FakeCommandRunner;
    use astrarium_toolchain::command::CommandError;

    use super::{Profile, run};
    use crate::check::StageFilters;

    fn write_chart(root: &Path, relative: &str, with_templates: bool) {
        let directory = root.join(relative);
        std::fs::create_dir_all(&directory).expect("chart directory");
        if with_templates {
            std::fs::create_dir_all(directory.join("templates")).expect("templates");
            std::fs::write(
                directory.join("templates/configmap.yaml"),
                "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: demo\n",
            )
            .expect("template");
        }
        std::fs::write(
            directory.join("Chart.yaml"),
            "apiVersion: v2\nname: demo\nversion: 0.1.0\n",
        )
        .expect("Chart.yaml");
        std::fs::write(directory.join("values.yaml"), "enabled: true\n").expect("values.yaml");
    }

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent directory");
        }
        std::fs::write(path, contents).expect("fixture file");
    }

    fn fixture() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write_chart(root, "demo", true);
        write_chart(root, "unused", false);
        write(root, "demo/values-prod.yaml", "image: prod\n");
        write(root, "demo/values-kind.yaml", "image: kind\n");
        write(root, "demo/values-upgrade-from.yaml", "image: old\n");
        write(
            root,
            "kustomized/kustomization.yaml",
            "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n",
        );
        write(root, "e2e/values-common.yaml", "global:\n  e2e: {}\n");
        write(
            root,
            "apps/values.yaml",
            r"
applications:
  - name: demoapp
    destination:
      namespace: demo-ns
    source:
      path: demo
      helm:
        valueFiles:
          - values-prod.yaml
    e2e:
      upgrade:
        from_values:
          - values-upgrade-from.yaml
  - name: custom
    destination:
      namespace: custom-ns
    source:
      path: demo
  - name: kustomized
    source:
      path: kustomized
applicationSets:
  - name: shared
    source:
      path: demo
    elements:
      - name: element
        valueFile: values-prod.yaml
",
        );
        directory
    }

    fn failure_status() -> ExitStatus {
        std::process::Command::new("sh")
            .args(["-c", "exit 1"])
            .status()
            .expect("failure status")
    }

    fn values_from_args(args: &[String]) -> Vec<String> {
        args.windows(2)
            .filter(|window| window[0] == "-f")
            .map(|window| window[1].clone())
            .collect()
    }

    #[tokio::test]
    async fn renders_default_and_catalogue_profiles_and_maps_kubeconform_output() {
        let directory = fixture();
        let root = directory.path();
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_error_for(
            "-summary",
            CommandError::Failed {
                command: "kubeconform".to_owned(),
                status: failure_status(),
                stdout: "002-demoapp-prod.yaml - ConfigMap demo is invalid\n".to_owned(),
                stderr: String::new(),
            },
        );

        let result = run(root, &StageFilters::default(), runner.clone()).await;
        assert_eq!(result.skipped_kustomize, vec!["kustomized".to_owned()]);
        assert_eq!(result.report.checks, 9);
        assert_eq!(result.rendered.len(), 9);
        assert_eq!(result.report.findings.len(), 1);
        let finding = &result.report.findings[0];
        assert_eq!(finding.subject.as_deref(), Some("kubeconform"));
        assert!(
            finding
                .message
                .contains("app demoapp (prod) - ConfigMap demo is invalid")
        );
        assert!(!finding.message.contains("002-demoapp-prod.yaml"));

        let subjects: Vec<&str> = result
            .rendered
            .iter()
            .map(|unit| unit.subject.as_str())
            .collect();
        assert!(subjects.contains(&"chart demo (default)"));
        assert!(subjects.contains(&"chart unused (default)"));
        assert!(subjects.contains(&"app demoapp (prod)"));
        assert!(subjects.contains(&"app demoapp (kind)"));
        assert!(subjects.contains(&"app demoapp (upgrade-from)"));
        assert!(subjects.contains(&"app custom (prod)"));
        assert!(subjects.contains(&"app element (kind)"));

        let demoapp_prod = result
            .rendered
            .iter()
            .find(|unit| unit.subject == "app demoapp (prod)")
            .expect("demoapp prod");
        assert_eq!(demoapp_prod.app.as_deref(), Some("demoapp"));
        assert_eq!(demoapp_prod.profile, Profile::Prod);
        assert_eq!(demoapp_prod.release_name, "demoapp");
        assert_eq!(demoapp_prod.namespace, "demo-ns");
        assert_eq!(demoapp_prod.source_dir, PathBuf::from("demo"));

        let element = result
            .rendered
            .iter()
            .find(|unit| unit.subject == "app element (kind)")
            .expect("element kind");
        assert_eq!(element.namespace, "element");

        assert_template_calls(root, &runner);
    }

    fn assert_template_calls(root: &Path, runner: &FakeCommandRunner) {
        let calls = runner.calls();
        let helm_calls: Vec<_> = calls.iter().filter(|call| call.program == "helm").collect();
        assert!(!helm_calls.is_empty());
        assert!(helm_calls.iter().all(|call| {
            call.env.contains_key("HELM_REPOSITORY_CONFIG")
                && call.env.contains_key("HELM_REPOSITORY_CACHE")
                && call.env.contains_key("HELM_CACHE_HOME")
        }));

        let template_calls: Vec<_> = helm_calls
            .iter()
            .filter(|call| call.args.first().is_some_and(|arg| arg == "template"))
            .collect();
        let demoapp_calls: Vec<_> = template_calls
            .iter()
            .filter(|call| call.args.get(1).is_some_and(|arg| arg == "demoapp"))
            .collect();
        assert_eq!(demoapp_calls.len(), 3);
        for call in &demoapp_calls {
            assert!(call.args.contains(&"--include-crds".to_owned()));
            assert!(call.args.contains(&"monitoring.coreos.com/v1".to_owned()));
            let namespace_index = call
                .args
                .iter()
                .position(|arg| arg == "--namespace")
                .expect("namespace flag");
            assert_eq!(call.args[namespace_index + 1], "demo-ns");
        }
        let mut value_sets: Vec<Vec<String>> = demoapp_calls
            .iter()
            .map(|call| values_from_args(&call.args))
            .collect();
        value_sets.sort();
        let common = root.join("e2e/values-common.yaml").display().to_string();
        let prod = root.join("demo/values-prod.yaml").display().to_string();
        let kind = root.join("demo/values-kind.yaml").display().to_string();
        let upgrade = root
            .join("demo/values-upgrade-from.yaml")
            .display()
            .to_string();
        let mut expected = vec![
            vec![prod.clone()],
            vec![common.clone(), prod.clone(), kind.clone()],
            vec![common, prod, kind, upgrade],
        ];
        expected.sort();
        assert_eq!(value_sets, expected);

        let kubeconform = calls
            .iter()
            .find(|call| call.program == "kubeconform")
            .expect("kubeconform call");
        assert_eq!(
            &kubeconform.args[..3],
            ["-strict", "-ignore-missing-schemas", "-summary"]
        );
        assert_eq!(kubeconform.tool(), None);
        assert!(kubeconform.timeout.is_some());
    }

    #[tokio::test]
    async fn app_and_path_filters_restrict_catalogue_and_chart_renders() {
        let directory = fixture();
        let root = directory.path();
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(
            root,
            &StageFilters {
                paths: vec![PathBuf::from("demo")],
                apps: vec!["demoapp".to_owned()],
            },
            runner.clone(),
        )
        .await;
        assert!(!result.report.has_findings(), "{}", result.report);
        assert_eq!(result.skipped_kustomize, Vec::<String>::new());
        assert_eq!(result.report.checks, 4);
        let subjects: Vec<&str> = result
            .rendered
            .iter()
            .map(|unit| unit.subject.as_str())
            .collect();
        assert_eq!(
            subjects,
            vec![
                "chart demo (default)",
                "app demoapp (prod)",
                "app demoapp (kind)",
                "app demoapp (upgrade-from)",
            ]
        );
    }

    #[tokio::test]
    async fn reports_unknown_app_filters_and_missing_values_files() {
        let directory = fixture();
        let root = directory.path();
        std::fs::remove_file(root.join("demo/values-prod.yaml")).expect("remove values");
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(
            root,
            &StageFilters {
                paths: Vec::new(),
                apps: vec!["demoapp".to_owned(), "missing-app".to_owned()],
            },
            runner,
        )
        .await;
        assert!(result.report.findings.iter().any(|finding| {
            finding
                .subject
                .as_deref()
                .is_some_and(|subject| subject.contains("--app missing-app"))
        }));
        assert!(result.report.findings.iter().any(|finding| {
            finding
                .subject
                .as_deref()
                .is_some_and(|subject| subject == "app demoapp (prod)")
                && finding
                    .message
                    .contains("values file values-prod.yaml does not exist")
        }));
    }

    #[tokio::test]
    async fn aggregates_lint_failures_without_running_kubeconform() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write_chart(root, "broken", true);
        write(
            root,
            "apps/values.yaml",
            "applications: []\napplicationSets: []\n",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_error_for(
            "lint",
            CommandError::Failed {
                command: "helm lint".to_owned(),
                status: failure_status(),
                stdout: "[ERROR] templates/configmap.yaml: broken\n".to_owned(),
                stderr: "Error: 1 chart(s) linted, 1 chart(s) failed\n".to_owned(),
            },
        );
        let result = run(root, &StageFilters::default(), runner.clone()).await;
        assert_eq!(result.report.checks, 1);
        assert_eq!(result.report.findings.len(), 1);
        let finding = &result.report.findings[0];
        assert_eq!(finding.subject.as_deref(), Some("chart broken (default)"));
        assert!(finding.message.contains("lint failed"));
        assert!(finding.message.contains("templates/configmap.yaml: broken"));
        assert_eq!(result.rendered, Vec::new());
        assert!(
            !runner
                .calls()
                .iter()
                .any(|call| call.program == "kubeconform")
        );
    }
}
