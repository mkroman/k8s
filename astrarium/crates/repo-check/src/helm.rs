//! Helm chart and catalogue profile rendering stage.
//!
//! Repository chart discovery excludes `charts/` and `templates/` components so
//! unpacked dependency subcharts are not linted standalone. Chart-local e2e
//! metadata is validated for all worktree `**/tests/e2e.yaml` files (including
//! dormant files) and attached to catalogue entries before Helm profiles are
//! planned; per-entry catalogue errors are reported without discarding valid
//! entries. `upgrade-from` renders disable e2e probes last like Astrarium's
//! rollout baseline and reject no-op `from_values` overlays. Kustomize
//! catalogue entries remain explicitly skipped by this stage and validated by
//! the `kustomize` stage; their local e2e metadata is still validated for
//! follow-up profile policies.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use astrarium_render::{HelmHome, PreparedChart, TemplateRenderer, TemplateRequest, merged_values};
use astrarium_suite::manifest::CatalogUpgrade;
use astrarium_toolchain::command::CommandRunner;
use futures::stream::{self, StreamExt};
use tempfile::Builder;
use tracing::debug;

use crate::catalog::{Catalog, CatalogEntry, load_local_e2e_metadata};
use crate::check::StageFilters;
use crate::command::{KubeconformCache, describe_render_error, preflight, run_kubeconform_batches};
use crate::config::RepoConfig;
use crate::report::{Finding, Report};
use crate::tools::ToolProbe;
use crate::worktree;

mod release;

pub use crate::render::{Profile, RenderedUnit};
pub use release::{ReleaseNameError, is_valid_release_name, release_name_for_chart};

const STAGE: &str = "helm";
const PREPARE_CONCURRENCY: usize = 4;
const RENDER_CONCURRENCY: usize = 8;
const API_VERSION: &str = "monitoring.coreos.com/v1";
/// Legacy namespace for chart-only default renders.
///
/// This preserves the legacy `hack/ci/validate-helm.sh` render namespace so
/// chart-only renders keep their historical context.
pub(crate) const LEGACY_CHART_NAMESPACE: &str = "monitoring";

/// The result of the Helm rendering stage.
#[derive(Clone, Debug, Default)]
pub struct HelmStageResult {
    /// Findings and check count for the stage.
    pub report: Report,
    /// Every successful Helm render for downstream validation.
    pub rendered: Vec<RenderedUnit>,
    /// Kustomize catalogue entries skipped by this stage.
    pub skipped_kustomize: Vec<String>,
    /// Indexes into `StageFilters::paths` that matched at least one chart or
    /// catalogue source.
    pub(crate) matched_path_filters: BTreeSet<usize>,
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

/// Catalogue planning results shared by preflight and job construction.
struct StagePlan {
    entries: Vec<CatalogEntry>,
    common_values: PathBuf,
    kind_available: bool,
    planned_checks: usize,
    has_helm_targets: bool,
    matched_path_filters: BTreeSet<usize>,
}

fn plan_stage(
    root: &Path,
    filters: &StageFilters,
    chart_dirs: &[PathBuf],
    config: &RepoConfig,
    report: &mut Report,
) -> StagePlan {
    let (mut entries, catalogue_checks, catalogue_fatal) =
        load_catalogue_entries(root, config, report);
    let e2e_findings = load_local_e2e_metadata(root, &config.catalog.e2e_file, &mut entries);
    let e2e_checks = e2e_findings.len();
    for finding in e2e_findings {
        report.add(finding);
    }
    let unknown_app_filters = if catalogue_fatal {
        0
    } else {
        validate_app_filters(&entries, filters, report)
    };
    let common_values = root.join(&config.catalog.common_values);
    let kind_available = common_values.is_file();
    let common_missing_finding =
        !kind_available && (config.catalog.common_values_explicit || !entries.is_empty());
    if common_missing_finding {
        let display = config.catalog.common_values.display().to_string();
        report.add(
            Finding::new(
                STAGE,
                format!("{display} is missing; kind and upgrade-from profiles were skipped"),
            )
            .with_subject(display)
            .with_path(config.catalog.common_values.clone()),
        );
    }
    let mut candidates = chart_dirs.to_vec();
    candidates.extend(entries.iter().map(|entry| entry.source.clone()));
    let matched_path_filters = worktree::matching_filter_indexes(root, &candidates, &filters.paths);
    let planned_checks = planned_checks(
        root,
        filters,
        chart_dirs,
        &entries,
        kind_available,
        catalogue_checks,
        common_missing_finding,
    ) + unknown_app_filters
        + e2e_checks;
    StagePlan {
        planned_checks,
        has_helm_targets: has_helm_targets(root, filters, chart_dirs, &entries),
        entries,
        common_values,
        kind_available,
        matched_path_filters,
    }
}

/// Runs the Helm chart and catalogue profile rendering stage.
pub async fn run(
    root: &Path,
    filters: &StageFilters,
    runner: Arc<dyn CommandRunner>,
    probe: &dyn ToolProbe,
) -> HelmStageResult {
    run_with_cache(root, filters, runner, probe, None).await
}

/// Runs the Helm stage, optionally using a shared `kubeconform` schema cache
/// directory.
pub(crate) async fn run_with_cache(
    root: &Path,
    filters: &StageFilters,
    runner: Arc<dyn CommandRunner>,
    probe: &dyn ToolProbe,
    cache: Option<&KubeconformCache>,
) -> HelmStageResult {
    let mut result = HelmStageResult::default();
    let config = match RepoConfig::load(root) {
        Ok(config) => config,
        Err(error) => {
            result.report.checks = 1;
            result.report.add(
                Finding::new(STAGE, error.to_string())
                    .with_subject("astrarium.toml")
                    .with_path(PathBuf::from("astrarium.toml")),
            );
            return result;
        }
    };
    let chart_dirs = match discover_chart_directories(root, filters) {
        Ok(chart_dirs) => chart_dirs,
        Err(error) => {
            result.report.checks = 1;
            result.report.add(Finding::new(STAGE, error.to_string()));
            return result;
        }
    };
    let plan = plan_stage(root, filters, &chart_dirs, &config, &mut result.report);
    result.matched_path_filters = plan.matched_path_filters.clone();
    if plan.has_helm_targets {
        let missing = preflight(probe, STAGE, &[config.render.helm.as_str(), "kubeconform"]);
        if !missing.is_empty() {
            for finding in missing {
                result.report.add(finding);
            }
            result.report.sort_findings();
            return result;
        }
    }
    result.report.checks = plan.planned_checks;
    if !plan.has_helm_targets && plan.planned_checks == 0 {
        result.report.sort_findings();
        return result;
    }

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
    let renderer = Arc::new(
        TemplateRenderer::new(Arc::clone(&runner))
            .with_home(home)
            .with_repositories(config.catalog.helm_repositories.clone())
            .with_helm_program(config.render.helm.clone()),
    );
    let prepared = prepare_all(root, &chart_dirs, &renderer, &mut result.report).await;
    let chart_namespace = config
        .render
        .namespace
        .as_deref()
        .unwrap_or(LEGACY_CHART_NAMESPACE);
    let mut jobs = default_jobs(&prepared, chart_namespace, &mut result.report);
    let (mut catalogue_jobs, skipped) = catalogue_jobs(
        root,
        filters,
        &plan.entries,
        &prepared,
        &plan.common_values,
        plan.kind_available,
        &mut result.report,
    );
    result.skipped_kustomize = skipped;
    jobs.append(&mut catalogue_jobs);
    for (index, job) in jobs.iter_mut().enumerate() {
        job.index = index;
    }
    if !jobs.is_empty() {
        render_jobs(&renderer, runner.as_ref(), jobs, cache, &mut result).await;
    }
    result.report.sort_findings();
    result
}

async fn render_jobs(
    renderer: &Arc<TemplateRenderer>,
    runner: &dyn CommandRunner,
    jobs: Vec<Job>,
    cache: Option<&KubeconformCache>,
    result: &mut HelmStageResult,
) {
    let temporary = match Builder::new().prefix("repo-check-helm-").tempdir() {
        Ok(temporary) => temporary,
        Err(error) => {
            result.report.add(Finding::new(
                STAGE,
                format!("failed to create temporary directory: {error}"),
            ));
            return;
        }
    };
    let rendered_dir = temporary.path().join("rendered");
    if let Err(error) = std::fs::create_dir_all(&rendered_dir) {
        result.report.add(Finding::new(
            STAGE,
            format!("failed to create {}: {error}", rendered_dir.display()),
        ));
        return;
    }
    let outcomes = execute_jobs(renderer, jobs).await;
    let mappings = record_outcomes(outcomes, &rendered_dir, result);
    run_kubeconform(runner, &rendered_dir, &mappings, cache, &mut result.report).await;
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
    cache: Option<&KubeconformCache>,
    report: &mut Report,
) {
    if mappings.is_empty() {
        return;
    }
    let local_cache;
    let cache = if let Some(cache) = cache {
        cache
    } else {
        local_cache = match Builder::new()
            .prefix("repo-check-kubeconform-cache-")
            .tempdir()
        {
            Ok(cache) => KubeconformCache::new(cache.path()),
            Err(error) => {
                report.add(
                    Finding::new(
                        STAGE,
                        format!("failed to create kubeconform cache directory: {error}"),
                    )
                    .with_subject("kubeconform"),
                );
                return;
            }
        };
        &local_cache
    };
    run_kubeconform_batches(runner, STAGE, rendered_dir, mappings, cache, report).await;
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
        .filter(|path| {
            !path.components().any(|component| {
                matches!(component.as_os_str().to_str(), Some("charts" | "templates"))
            })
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

fn default_jobs(
    prepared: &BTreeMap<PathBuf, PreparedChart>,
    namespace: &str,
    report: &mut Report,
) -> Vec<Job> {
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
            namespace: namespace.to_owned(),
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

fn entry_selected(root: &Path, entry: &CatalogEntry, filters: &StageFilters) -> bool {
    (filters.apps.is_empty() || filters.apps.iter().any(|name| name == &entry.name))
        && worktree::matches_path_filters(root, &entry.source, &filters.paths)
}

fn upgrade_configured(entry: &CatalogEntry) -> bool {
    entry
        .e2e
        .as_ref()
        .and_then(|e2e| e2e.upgrade.as_ref())
        .is_some_and(|upgrade| upgrade.enabled && !upgrade.from_values.is_empty())
}

fn has_helm_targets(
    root: &Path,
    filters: &StageFilters,
    chart_dirs: &[PathBuf],
    entries: &[CatalogEntry],
) -> bool {
    !chart_dirs.is_empty()
        || entries
            .iter()
            .filter(|entry| entry_selected(root, entry, filters))
            .any(|entry| root.join(&entry.source).join("Chart.yaml").is_file())
}

fn planned_checks(
    root: &Path,
    filters: &StageFilters,
    chart_dirs: &[PathBuf],
    entries: &[CatalogEntry],
    kind_available: bool,
    catalogue_checks: usize,
    common_missing_finding: bool,
) -> usize {
    let mut checks = chart_dirs.len() + catalogue_checks + usize::from(common_missing_finding);
    for entry in entries {
        if !entry_selected(root, entry, filters) {
            continue;
        }
        let source_root = root.join(&entry.source);
        if source_root.join("Chart.yaml").is_file() {
            checks += 1;
            if kind_available {
                checks += 1;
                if upgrade_configured(entry) {
                    checks += 1;
                }
            }
        } else if !is_kustomization(&source_root) {
            checks += 1;
        }
    }
    checks
}

fn catalogue_jobs(
    root: &Path,
    filters: &StageFilters,
    entries: &[CatalogEntry],
    prepared: &BTreeMap<PathBuf, PreparedChart>,
    common_values: &Path,
    kind_available: bool,
    report: &mut Report,
) -> (Vec<Job>, Vec<String>) {
    let mut jobs = Vec::new();
    let mut skipped = Vec::new();
    for entry in entries {
        if !entry_selected(root, entry, filters) {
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
            report.add(
                Finding::new(
                    STAGE,
                    format!(
                        "Helm chart {} for app {} was not prepared",
                        entry.source.display(),
                        entry.name
                    ),
                )
                .with_subject(format!("app {}", entry.name))
                .with_path(chart_yaml_path(&entry.source)),
            );
            continue;
        };
        entry_jobs(
            entry,
            chart,
            &source_root,
            common_values,
            kind_available,
            &mut jobs,
            report,
        );
    }
    (jobs, skipped)
}

fn load_catalogue_entries(
    root: &Path,
    config: &RepoConfig,
    report: &mut Report,
) -> (Vec<CatalogEntry>, usize, bool) {
    let relative = &config.catalog.apps;
    let catalogue_path = root.join(relative);
    let subject = relative.display().to_string();
    let catalog = match Catalog::load(&catalogue_path) {
        Ok(catalog) => catalog,
        Err(error) => {
            report.add(
                Finding::new(STAGE, error.to_string())
                    .with_subject(subject)
                    .with_path(relative.clone()),
            );
            return (Vec::new(), 1, true);
        }
    };
    match catalog.expand_collecting() {
        Ok((entries, errors)) => {
            let error_count = errors.len();
            for error in errors {
                report.add(
                    Finding::new(STAGE, error.to_string())
                        .with_subject(subject.clone())
                        .with_path(relative.clone()),
                );
            }
            (entries, error_count, false)
        }
        Err(error) => {
            report.add(
                Finding::new(STAGE, error.to_string())
                    .with_subject(subject)
                    .with_path(relative.clone()),
            );
            (Vec::new(), 1, true)
        }
    }
}

fn validate_app_filters(
    entries: &[CatalogEntry],
    filters: &StageFilters,
    report: &mut Report,
) -> usize {
    let known_names = entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect::<BTreeSet<_>>();
    let mut unknown = 0;
    for requested in &filters.apps {
        if !known_names.contains(requested.as_str()) {
            unknown += 1;
            report.add(
                Finding::new(
                    STAGE,
                    format!("no catalogue entry matches --app {requested}"),
                )
                .with_subject(format!("--app {requested}")),
            );
        }
    }
    unknown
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
            resolve_upgrade_values(entry, source_root, &kind_values, upgrade, report)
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
    kind_values: &[PathBuf],
    upgrade: &CatalogUpgrade,
    report: &mut Report,
) -> Option<Vec<PathBuf>> {
    let mut values = kind_values.to_vec();
    for value_file in &upgrade.from_values {
        let resolved = source_root.join(value_file);
        if !resolved.is_file() {
            // Missing files are reported by chart-local e2e validation for
            // both enabled and disabled upgrade blocks.
            return None;
        }
        values.push(resolved);
    }
    let inline = upgrade_inline_values();
    let baseline = merged_values(None, &values, &inline);
    let current = merged_values(None, kind_values, &inline);
    if let (Ok(baseline), Ok(current)) = (baseline, current)
        && baseline == current
    {
        report.add(
            Finding::new(
                STAGE,
                "upgrade.from_values did not change the merged values; the upgrade baseline would match the current kind values",
            )
            .with_subject(format!("app {} (upgrade-from)", entry.name))
            .with_path(entry.source.join(&upgrade.from_values[0])),
        );
        return None;
    }
    Some(values)
}

/// Returns the baseline inline values override for `upgrade-from` renders.
///
/// Mirrors Astrarium's rollout preparation, which disables e2e probes last so
/// probe Jobs are not part of the upgrade baseline.
fn upgrade_inline_values() -> serde_json::Value {
    serde_json::json!({"e2e": {"enabled": false}})
}

fn profile_job(
    entry: &CatalogEntry,
    profile: Profile,
    chart: &PreparedChart,
    values_files: Vec<PathBuf>,
) -> Job {
    let inline_values = (profile == Profile::UpgradeFrom).then(upgrade_inline_values);
    let request = TemplateRequest {
        release_name: entry.name.clone(),
        namespace: entry.namespace.clone(),
        values_files,
        inline_values,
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

/// Renders one repository chart's default profile on demand for policy
/// prerequisites that were excluded by a `--path` filter.
///
/// This reuses the Helm stage's isolated Helm home, repository configuration
/// and configured Helm program. Errors are formatted for findings.
///
/// # Errors
///
/// Returns a formatted message when the isolated Helm home cannot be created,
/// the chart cannot be prepared or rendered, or its release name is invalid.
pub(crate) async fn render_chart_default(
    root: &Path,
    config: &RepoConfig,
    chart_dir: &Path,
    runner: Arc<dyn CommandRunner>,
) -> Result<String, String> {
    let home = HelmHome::temporary().map_err(|error| {
        format!(
            "failed to create isolated Helm home: {}",
            describe_render_error(&error)
        )
    })?;
    let renderer = TemplateRenderer::new(runner)
        .with_home(home)
        .with_repositories(config.catalog.helm_repositories.clone())
        .with_helm_program(config.render.helm.clone());
    let source = root.join(chart_dir);
    let prepared = renderer.prepare_chart(&source).await.map_err(|error| {
        format!(
            "failed to prepare chart:\n{}",
            describe_render_error(&error)
        )
    })?;
    let release_name = release_name_for_chart(chart_dir)
        .map_err(|error| format!("cannot derive Helm release name: {error}"))?;
    let namespace = config
        .render
        .namespace
        .as_deref()
        .unwrap_or(LEGACY_CHART_NAMESPACE);
    let request = TemplateRequest {
        release_name,
        namespace: namespace.to_owned(),
        values_files: Vec::new(),
        inline_values: None,
        api_versions: api_versions(),
        include_crds: true,
        extra_args: Vec::new(),
    };
    let manifests = renderer
        .render(&prepared, &request)
        .await
        .map_err(|error| format!("helm render failed:\n{}", describe_render_error(&error)))?;
    Ok(manifests.raw_yaml)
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

    use super::{LEGACY_CHART_NAMESPACE, Profile, run};
    use crate::check::StageFilters;
    use crate::tools::{AvailableTools, MissingTools};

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
            "demo/tests/e2e.yaml",
            "applications:\n  demoapp:\n    upgrade:\n      from_values:\n        - values-upgrade-from.yaml\n",
        );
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
projects:
  - name: proj
    destinations:
      - namespace: demo-ns
  - name: custom-proj
    destinations:
      - namespace: custom-ns
  - name: shared-proj
    destinations:
      - namespace: element
applications:
  - name: demoapp
    project: proj
    destination:
      namespace: demo-ns
    source:
      path: demo
      helm:
        valueFiles:
          - values-prod.yaml
  - name: custom
    project: custom-proj
    destination:
      namespace: custom-ns
    source:
      path: demo
  - name: kustomized
    project: proj
    source:
      path: kustomized
applicationSets:
  - name: shared
    project: shared-proj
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
            "002-demoapp-prod.yaml",
            CommandError::Failed {
                command: "kubeconform".to_owned(),
                status: failure_status(),
                stdout: "002-demoapp-prod.yaml - ConfigMap demo is invalid\n".to_owned(),
                stderr: String::new(),
            },
        );

        let result = run(
            root,
            &StageFilters::default(),
            runner.clone(),
            &AvailableTools,
        )
        .await;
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

        let default_chart = result
            .rendered
            .iter()
            .find(|unit| unit.subject == "chart demo (default)")
            .expect("chart default");
        assert_eq!(default_chart.namespace, LEGACY_CHART_NAMESPACE);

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
        let default_calls: Vec<_> = template_calls
            .iter()
            .filter(|call| call.args.get(1).is_some_and(|arg| arg == "demo"))
            .collect();
        assert_eq!(default_calls.len(), 1);
        let default_namespace = default_calls[0]
            .args
            .iter()
            .position(|arg| arg == "--namespace")
            .expect("default namespace flag");
        assert_eq!(default_calls[0].args[default_namespace + 1], "monitoring");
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
        let value_sets: Vec<Vec<String>> = demoapp_calls
            .iter()
            .map(|call| values_from_args(&call.args))
            .collect();
        let common = root.join("e2e/values-common.yaml").display().to_string();
        let prod = root.join("demo/values-prod.yaml").display().to_string();
        let kind = root.join("demo/values-kind.yaml").display().to_string();
        let upgrade = root
            .join("demo/values-upgrade-from.yaml")
            .display()
            .to_string();
        assert!(value_sets.contains(&vec![prod.clone()]));
        assert!(value_sets.contains(&vec![common.clone(), prod.clone(), kind.clone()]));
        let upgrade_call = value_sets
            .iter()
            .find(|values| values.contains(&upgrade))
            .expect("upgrade-from template call");
        assert_eq!(&upgrade_call[..4], [common, prod, kind, upgrade].as_slice());
        assert_eq!(upgrade_call.len(), 5);
        assert!(
            Path::new(&upgrade_call[4])
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        );

        let kubeconform_calls: Vec<_> = calls
            .iter()
            .filter(|call| call.program == "kubeconform")
            .collect();
        assert!(!kubeconform_calls.is_empty());
        let mut files = Vec::new();
        for kubeconform in &kubeconform_calls {
            assert_eq!(
                &kubeconform.args[..3],
                ["-strict", "-ignore-missing-schemas", "-cache"]
            );
            assert!(!kubeconform.args.iter().any(|arg| arg == "-summary"));
            assert_eq!(kubeconform.tool(), None);
            assert!(kubeconform.cwd.is_some());
            assert!(kubeconform.timeout.is_some());
            files.extend(
                kubeconform.args[4..]
                    .iter()
                    .filter(|arg| {
                        Path::new(arg)
                            .extension()
                            .is_some_and(|extension| extension.eq_ignore_ascii_case("yaml"))
                    })
                    .cloned(),
            );
        }
        files.sort();
        assert_eq!(files.len(), 9);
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
            &AvailableTools,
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
            &AvailableTools,
        )
        .await;
        assert_eq!(result.report.checks, 6);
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
    async fn unknown_app_filter_counts_a_check_in_kustomize_only_repo() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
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
projects:
  - name: proj
    destinations:
      - namespace: ns
applications:
  - name: kustomized
    project: proj
    source:
      path: kustomized
applicationSets: []
",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(
            root,
            &StageFilters {
                paths: Vec::new(),
                apps: vec!["missing-app".to_owned()],
            },
            runner,
            &AvailableTools,
        )
        .await;
        assert_eq!(result.report.checks, 1);
        assert_eq!(result.report.findings.len(), 1);
        assert_eq!(
            result.report.findings[0].subject.as_deref(),
            Some("--app missing-app")
        );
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
        let result = run(
            root,
            &StageFilters::default(),
            runner.clone(),
            &AvailableTools,
        )
        .await;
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

    #[tokio::test]
    async fn normalizes_dot_prefixed_catalogue_sources_and_renders_them() {
        let directory = fixture();
        let root = directory.path();
        write(
            root,
            "demo/tests/e2e.yaml",
            "applications:\n  normalized: {}\n",
        );
        write(
            root,
            "apps/values.yaml",
            r"
projects:
  - name: proj
    destinations:
      - namespace: demo-ns
applications:
  - name: normalized
    project: proj
    destination:
      namespace: demo-ns
    source:
      path: ./demo/
",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(root, &StageFilters::default(), runner, &AvailableTools).await;
        assert!(!result.report.has_findings(), "{}", result.report);
        assert_eq!(result.report.checks, 4);
        let normalized = result
            .rendered
            .iter()
            .find(|unit| unit.subject == "app normalized (prod)")
            .expect("normalized app prod");
        assert_eq!(normalized.source_dir, PathBuf::from("demo"));
        assert!(
            result
                .rendered
                .iter()
                .any(|unit| unit.subject == "app normalized (kind)")
        );
    }

    #[tokio::test]
    async fn chart_local_e2e_findings_are_counted() {
        let directory = fixture();
        let root = directory.path();
        write(
            root,
            "zigbee2mqtt/tests/e2e.yaml",
            "applications:\n  zigbee2mqtt:\n    unknown_field: true\n",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(root, &StageFilters::default(), runner, &AvailableTools).await;
        assert_eq!(result.report.checks, 10);
        assert_eq!(result.report.findings.len(), 1);
        let finding = &result.report.findings[0];
        assert!(
            finding
                .message
                .contains("failed to parse chart-local e2e metadata")
        );
        assert_eq!(
            finding.path,
            Some(PathBuf::from("zigbee2mqtt/tests/e2e.yaml"))
        );
        assert_eq!(result.rendered.len(), 9);
    }

    #[tokio::test]
    async fn excludes_unpacked_subcharts_from_chart_discovery() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write_chart(root, "parent", true);
        write(
            root,
            "parent/Chart.yaml",
            "apiVersion: v2\nname: parent\nversion: 0.1.0\ndependencies:\n  - name: sub\n    version: 0.1.0\n",
        );
        write(
            root,
            "parent/charts/sub/Chart.yaml",
            "apiVersion: v2\nname: sub\nversion: 0.1.0\n",
        );
        write(
            root,
            "parent/charts/sub/templates/configmap.yaml",
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ required \"parent value\" .Values.parentRequired }}\n",
        );
        write(
            root,
            "parent/values.yaml",
            "enabled: true\nsub:\n  parentRequired: from-parent\n",
        );
        write(
            root,
            "apps/values.yaml",
            "applications: []\napplicationSets: []\n",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(
            root,
            &StageFilters::default(),
            runner.clone(),
            &AvailableTools,
        )
        .await;
        assert!(!result.report.has_findings(), "{}", result.report);
        assert_eq!(result.report.checks, 1);
        assert_eq!(result.rendered.len(), 1);
        assert_eq!(result.rendered[0].subject, "chart parent (default)");
        assert!(
            result
                .rendered
                .iter()
                .all(|unit| !unit.subject.contains("charts/sub"))
        );
        assert!(runner.calls().iter().all(|call| {
            call.args
                .iter()
                .all(|argument| !argument.contains("charts/sub"))
        }));
    }

    #[tokio::test]
    async fn no_op_upgrade_from_values_is_reported() {
        let directory = fixture();
        let root = directory.path();
        write(root, "demo/values-upgrade-from.yaml", "image: kind\n");
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(root, &StageFilters::default(), runner, &AvailableTools).await;
        assert_eq!(result.report.checks, 9);
        assert_eq!(result.rendered.len(), 8);
        assert_eq!(result.report.findings.len(), 1);
        let finding = &result.report.findings[0];
        assert_eq!(
            finding.subject.as_deref(),
            Some("app demoapp (upgrade-from)")
        );
        assert!(finding.message.contains("did not change the merged values"));
        assert!(
            result
                .rendered
                .iter()
                .all(|unit| unit.profile != Profile::UpgradeFrom)
        );
    }

    #[test]
    fn upgrade_inline_values_disable_e2e_probes_last() {
        assert_eq!(
            super::upgrade_inline_values(),
            serde_json::json!({"e2e": {"enabled": false}})
        );
    }

    #[tokio::test]
    async fn partial_catalogue_errors_keep_good_entries_e2e_checks_and_filters() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write_chart(root, "goodapp", true);
        write(root, "goodapp/values-prod.yaml", "image: prod\n");
        write(root, "goodapp/values-kind.yaml", "image: kind\n");
        write(root, "e2e/values-common.yaml", "global:\n  e2e: {}\n");
        write(
            root,
            "goodapp/tests/e2e.yaml",
            "applications:\n  goodapp: {}\n  ghost: {}\n",
        );
        write(
            root,
            "apps/values.yaml",
            r"
projects:
  - name: proj
    destinations:
      - namespace: ns
applications:
  - name: broken
    project: missing
    destination:
      namespace: ns
    source:
      path: broken-chart
  - name: goodapp
    project: proj
    destination:
      namespace: ns
    source:
      path: goodapp
      helm:
        valueFiles:
          - values-prod.yaml
",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(
            root,
            &StageFilters {
                paths: Vec::new(),
                apps: vec!["goodapp".to_owned(), "nonexistent".to_owned()],
            },
            runner,
            &AvailableTools,
        )
        .await;
        assert_eq!(result.report.checks, 6);
        assert_eq!(result.report.findings.len(), 3, "{}", result.report);
        assert!(result.report.findings.iter().any(|finding| {
            finding
                .message
                .contains("references unknown project \"missing\"")
        }));
        assert!(
            result
                .report
                .findings
                .iter()
                .any(|finding| { finding.message.contains("unknown application \"ghost\"") })
        );
        assert!(result.report.findings.iter().any(|finding| {
            finding
                .subject
                .as_deref()
                .is_some_and(|subject| subject.contains("--app nonexistent"))
        }));
        assert!(
            result
                .rendered
                .iter()
                .any(|unit| unit.subject == "app goodapp (prod)")
        );
        assert!(
            result
                .rendered
                .iter()
                .any(|unit| unit.subject == "app goodapp (kind)")
        );
        assert!(
            result
                .rendered
                .iter()
                .any(|unit| unit.subject == "chart goodapp (default)")
        );
    }

    #[tokio::test]
    async fn missing_prepared_chart_emits_a_finding_and_counts_targets() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write_chart(root, "ignored-chart", true);
        write(root, ".gitignore", "ignored-chart/\n");
        write(root, "e2e/values-common.yaml", "global:\n  e2e: {}\n");
        write(
            root,
            "apps/values.yaml",
            r"
projects:
  - name: proj
    destinations:
      - namespace: ns
applications:
  - name: ignoredapp
    project: proj
    destination:
      namespace: ns
    source:
      path: ignored-chart
",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(
            root,
            &StageFilters::default(),
            runner.clone(),
            &AvailableTools,
        )
        .await;
        assert_eq!(result.report.checks, 2);
        assert_eq!(result.report.findings.len(), 1);
        let finding = &result.report.findings[0];
        assert_eq!(finding.subject.as_deref(), Some("app ignoredapp"));
        assert!(finding.message.contains("ignored-chart"));
        assert!(finding.message.contains("was not prepared"));
        assert_eq!(result.rendered, Vec::new());
        assert_eq!(runner.call_count(), 0);
    }

    #[tokio::test]
    async fn failed_chart_preparation_counts_its_target() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write(
            root,
            "broken/Chart.yaml",
            "apiVersion: v2\nversion: 0.1.0\n",
        );
        write(
            root,
            "apps/values.yaml",
            "applications: []\napplicationSets: []\n",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(
            root,
            &StageFilters::default(),
            runner.clone(),
            &AvailableTools,
        )
        .await;
        assert_eq!(result.report.checks, 1);
        assert_eq!(result.report.findings.len(), 1);
        let finding = &result.report.findings[0];
        assert_eq!(finding.subject.as_deref(), Some("chart broken"));
        assert!(finding.message.contains("failed to prepare chart"));
        assert_eq!(result.rendered, Vec::new());
        assert_eq!(runner.call_count(), 0);
    }

    fn configured_fixture() -> tempfile::TempDir {
        let directory = fixture();
        let root = directory.path();
        write(
            root,
            "demo/tests/e2e.yaml",
            "applications:\n  configured-app: {}\n",
        );
        write(root, "custom/common.yaml", "global:\n  custom: true\n");
        write(
            root,
            "custom/values.yaml",
            r"
projects:
  - name: proj
    destinations:
      - namespace: app-ns
applications:
  - name: configured-app
    project: proj
    destination:
      namespace: app-ns
    source:
      path: demo
      helm:
        valueFiles:
          - values-prod.yaml
applicationSets: []
",
        );
        write(
            root,
            "astrarium.toml",
            r#"
[catalog]
apps = "custom/values.yaml"
e2e_file = "tests/e2e.yaml"
common_values = "./custom/common.yaml"

[[catalog.helm_repositories]]
name = "configured-repo"
url = "https://charts.example.test"

[render]
helm = "custom-helm"
namespace = "custom-ns"

[ignored]
unknown = true
"#,
        );
        directory
    }

    #[tokio::test]
    async fn uses_configured_paths_repositories_helm_program_and_namespace() {
        let directory = configured_fixture();
        let root = directory.path();
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(
            root,
            &StageFilters::default(),
            runner.clone(),
            &AvailableTools,
        )
        .await;
        assert!(!result.report.has_findings(), "{}", result.report);
        assert_eq!(result.report.checks, 4);
        assert_eq!(result.rendered.len(), 4);
        assert_eq!(result.skipped_kustomize, Vec::<String>::new());
        assert!(
            result
                .rendered
                .iter()
                .all(|unit| unit.subject != "app demoapp (prod)")
        );
        for unit in &result.rendered {
            if unit.subject.starts_with("chart ") {
                assert_eq!(unit.namespace, "custom-ns");
            } else {
                assert_eq!(unit.namespace, "app-ns");
            }
        }

        let calls = runner.calls();
        assert!(!calls.is_empty());
        assert!(
            calls
                .iter()
                .filter(|call| call.program != "kubeconform")
                .all(|call| call.program == "custom-helm")
        );
        assert!(calls.iter().any(|call| call.program == "custom-helm"));
        let repository = calls
            .iter()
            .find(|call| {
                call.args.first().is_some_and(|arg| arg == "repo")
                    && call.args.get(1).is_some_and(|arg| arg == "add")
            })
            .expect("repository registration");
        assert!(repository.args.contains(&"configured-repo".to_owned()));
        assert!(
            repository
                .args
                .contains(&"https://charts.example.test".to_owned())
        );

        let template_calls: Vec<_> = calls
            .iter()
            .filter(|call| call.args.first().is_some_and(|arg| arg == "template"))
            .collect();
        let default_call = template_calls
            .iter()
            .find(|call| call.args.get(1).is_some_and(|arg| arg == "demo"))
            .expect("default chart template call");
        let namespace_index = default_call
            .args
            .iter()
            .position(|arg| arg == "--namespace")
            .expect("namespace flag");
        assert_eq!(default_call.args[namespace_index + 1], "custom-ns");

        let configured_calls: Vec<_> = template_calls
            .iter()
            .filter(|call| call.args.get(1).is_some_and(|arg| arg == "configured-app"))
            .collect();
        assert_eq!(configured_calls.len(), 2);
        let common = root.join("custom/common.yaml").display().to_string();
        let prod = root.join("demo/values-prod.yaml").display().to_string();
        let kind = root.join("demo/values-kind.yaml").display().to_string();
        let mut value_sets: Vec<Vec<String>> = configured_calls
            .iter()
            .map(|call| values_from_args(&call.args))
            .collect();
        value_sets.sort();
        let mut expected = vec![vec![prod.clone()], vec![common, prod, kind]];
        expected.sort();
        assert_eq!(value_sets, expected);
    }

    #[tokio::test]
    async fn missing_configured_common_values_is_reported_once() {
        let directory = fixture();
        let root = directory.path();
        write(
            root,
            "astrarium.toml",
            "[catalog]\ne2e_file = \"tests/e2e.yaml\"\ncommon_values = \"custom/missing.yaml\"\n",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(root, &StageFilters::default(), runner, &AvailableTools).await;
        assert_eq!(result.report.checks, 6);
        assert_eq!(result.report.findings.len(), 1);
        let finding = &result.report.findings[0];
        assert_eq!(finding.subject.as_deref(), Some("custom/missing.yaml"));
        assert!(finding.message.contains("custom/missing.yaml is missing"));
        assert!(
            result
                .rendered
                .iter()
                .all(|unit| unit.profile == Profile::Prod || unit.profile == Profile::Default)
        );
    }

    #[tokio::test]
    async fn missing_configured_helm_program_emits_one_finding() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write_chart(root, "demo", true);
        write(
            root,
            "apps/values.yaml",
            "applications: []\napplicationSets: []\n",
        );
        write(
            root,
            "astrarium.toml",
            "[render]\nhelm = \"repo-check-missing-helm\"\n",
        );
        let probe = MissingTools::missing(&["repo-check-missing-helm"]);
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run(root, &StageFilters::default(), runner.clone(), &probe).await;
        assert_eq!(result.report.checks, 0);
        assert_eq!(result.report.findings.len(), 1);
        let finding = &result.report.findings[0];
        assert_eq!(finding.subject.as_deref(), Some("repo-check-missing-helm"));
        assert!(finding.message.contains("not installed or not on PATH"));
        assert_eq!(runner.call_count(), 0);
    }
}
