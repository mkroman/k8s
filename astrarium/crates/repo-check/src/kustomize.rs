//! Kustomize build and `kubeconform` validation stage.
//!
//! Every discovered worktree Kustomization is built once (deduplicated by
//! directory) and validated in bounded batches. The stage also renders the
//! `prod` and `kind` profiles of catalogue applications whose source is a
//! Kustomization (without Helm values layers), reusing builds for shared
//! directories, and exposes both catalogue profile units and all worktree
//! outputs to the policy stage.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use astrarium_toolchain::command::{CommandError, CommandOutput, CommandRunner, CommandSpec, Tool};
use futures::stream::{self, StreamExt};
use tempfile::Builder;

use crate::catalog::{Catalog, CatalogEntry};
use crate::check::StageFilters;
use crate::command::{
    KubeconformCache, describe_command_error, preflight, run_kubeconform_batches,
};
use crate::config::RepoConfig;
use crate::render::{Profile, RenderedUnit};
use crate::report::{Finding, Report};
use crate::tools::ToolProbe;
use crate::worktree;

/// Stage name used in findings.
pub const STAGE: &str = "kustomize";

const BUILD_TIMEOUT: Duration = Duration::from_secs(300);
const BUILD_CONCURRENCY: usize = 8;

/// A discovered Kustomization directory and its manifest file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kustomization {
    /// The directory relative to the repository root.
    pub directory: PathBuf,
    /// The discovered `kustomization.yaml` or `kustomization.yml` path
    /// relative to the repository root.
    pub file: PathBuf,
}

/// Discovers Kustomization directories below `root`, optionally filtered.
///
/// When both `kustomization.yaml` and `kustomization.yml` exist in one
/// directory, the YAML file is retained.
///
/// # Errors
///
/// Returns a [`worktree::WorktreeError`] when repository discovery fails.
pub fn discover_kustomizations(
    root: &Path,
    filters: &StageFilters,
) -> Result<Vec<Kustomization>, worktree::WorktreeError> {
    let files = worktree::discover_files(root)?;
    let mut kustomizations: Vec<Kustomization> = files
        .into_iter()
        .filter(|path| {
            matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some("kustomization.yaml" | "kustomization.yml")
            )
        })
        .filter_map(|file| {
            let directory = file.parent().map(Path::to_path_buf)?;
            Some(Kustomization { directory, file })
        })
        .filter(|kustomization| {
            worktree::matches_path_filters(root, &kustomization.directory, &filters.paths)
        })
        .collect();
    kustomizations.sort_by(|left, right| {
        left.directory
            .cmp(&right.directory)
            .then_with(|| left.file.cmp(&right.file))
    });
    kustomizations.dedup_by(|left, right| left.directory == right.directory);
    Ok(kustomizations)
}

/// One successful `kustomize build` output for a worktree Kustomization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KustomizationOutput {
    /// The directory relative to the repository root.
    pub directory: PathBuf,
    /// The discovered `kustomization.yaml` or `kustomization.yml` path
    /// relative to the repository root.
    pub file: PathBuf,
    /// The raw rendered YAML stream.
    pub raw_yaml: String,
}

/// The Kustomize stage result, including which path filters matched targets
/// and the rendered catalogue profiles and worktree outputs.
pub(crate) struct KustomizeStageResult {
    pub(crate) report: Report,
    pub(crate) matched_path_filters: BTreeSet<usize>,
    pub(crate) rendered: Vec<RenderedUnit>,
    pub(crate) kustomizations: Vec<KustomizationOutput>,
}

fn empty_kustomize_result(matched_path_filters: BTreeSet<usize>) -> KustomizeStageResult {
    KustomizeStageResult {
        report: Report::default(),
        matched_path_filters,
        rendered: Vec::new(),
        kustomizations: Vec::new(),
    }
}

struct KustomizeProfilePlan {
    entry: CatalogEntry,
    prod_dir: PathBuf,
    kind_dir: PathBuf,
}

impl KustomizeProfilePlan {
    fn unit(&self, profile: Profile, raw_yaml: &str) -> RenderedUnit {
        RenderedUnit {
            subject: format!("app {} ({})", self.entry.name, profile.as_str()),
            app: Some(self.entry.name.clone()),
            profile,
            source_dir: self.entry.source.clone(),
            release_name: self.entry.name.clone(),
            namespace: self.entry.namespace.clone(),
            raw_yaml: raw_yaml.to_owned(),
        }
    }
}

#[derive(Default)]
struct RecordedBuilds {
    mappings: BTreeMap<String, String>,
    outputs: BTreeMap<PathBuf, String>,
    kustomizations: Vec<KustomizationOutput>,
}

/// Runs the Kustomize build and `kubeconform` stage against `root`.
pub async fn run(
    root: &Path,
    filters: &StageFilters,
    runner: Arc<dyn CommandRunner>,
    probe: &dyn ToolProbe,
) -> Report {
    run_stage(root, filters, runner, probe, None).await.report
}

/// Runs the Kustomize stage, optionally using a shared `kubeconform` schema
/// cache.
pub(crate) async fn run_stage(
    root: &Path,
    filters: &StageFilters,
    runner: Arc<dyn CommandRunner>,
    probe: &dyn ToolProbe,
    cache: Option<&KubeconformCache>,
) -> KustomizeStageResult {
    let mut report = Report::default();
    let discovered = match discover_kustomizations(root, filters) {
        Ok(kustomizations) => kustomizations,
        Err(error) => {
            report.checks = 1;
            report.add(Finding::new(STAGE, error.to_string()));
            let mut result = empty_kustomize_result(BTreeSet::new());
            result.report = report;
            return result;
        }
    };
    let matched_path_filters = worktree::matching_filter_indexes(
        root,
        &discovered
            .iter()
            .map(|kustomization| kustomization.directory.clone())
            .collect::<Vec<_>>(),
        &filters.paths,
    );
    let (profile_plans, profile_findings) = plan_profiles(root, filters);
    for finding in profile_findings {
        report.checks += 1;
        report.add(finding);
    }
    let mut targets: BTreeMap<PathBuf, Kustomization> = discovered
        .into_iter()
        .map(|kustomization| (kustomization.directory.clone(), kustomization))
        .collect();
    for plan in &profile_plans {
        for directory in [&plan.prod_dir, &plan.kind_dir] {
            targets
                .entry(directory.clone())
                .or_insert_with(|| Kustomization {
                    directory: directory.clone(),
                    file: kustomization_file(root, directory),
                });
        }
    }
    if targets.is_empty() {
        report.sort_findings();
        let mut result = empty_kustomize_result(matched_path_filters);
        result.report = report;
        return result;
    }
    let missing = preflight(probe, STAGE, &["kustomize", "kubeconform"]);
    if !missing.is_empty() {
        for finding in missing {
            report.add(finding);
        }
        report.sort_findings();
        let mut result = empty_kustomize_result(matched_path_filters);
        result.report = report;
        return result;
    }
    let temporary = match Builder::new().prefix("repo-check-kustomize-").tempdir() {
        Ok(temporary) => temporary,
        Err(error) => {
            report.checks += 1;
            report.add(Finding::new(
                STAGE,
                format!("failed to create temporary directory: {error}"),
            ));
            let mut result = empty_kustomize_result(matched_path_filters);
            result.report = report;
            return result;
        }
    };
    report.checks += targets.len();
    let outcomes = build_kustomizations(root, targets.into_values().collect(), &runner).await;
    let recorded = record_build_outcomes(outcomes, temporary.path(), &mut report);

    validate_rendered_outputs(
        runner.as_ref(),
        temporary.path(),
        &recorded.mappings,
        cache,
        &mut report,
    )
    .await;
    report.sort_findings();
    let rendered = profile_units(&profile_plans, &recorded.outputs);
    KustomizeStageResult {
        report,
        matched_path_filters,
        rendered,
        kustomizations: recorded.kustomizations,
    }
}

fn plan_profiles(root: &Path, filters: &StageFilters) -> (Vec<KustomizeProfilePlan>, Vec<Finding>) {
    let config = match RepoConfig::load(root) {
        Ok(config) => config,
        Err(error) => {
            return (
                Vec::new(),
                vec![
                    Finding::new(
                        STAGE,
                        format!("failed to load configuration for Kustomize profiles: {error}"),
                    )
                    .with_subject("astrarium.toml")
                    .with_path(PathBuf::from("astrarium.toml")),
                ],
            );
        }
    };
    let apps_path = root.join(&config.catalog.apps);
    if !apps_path.exists() {
        return (Vec::new(), Vec::new());
    }
    let catalog = match Catalog::load(&apps_path) {
        Ok(catalog) => catalog,
        Err(error) => {
            return (
                Vec::new(),
                vec![
                    Finding::new(STAGE, error.to_string())
                        .with_subject(config.catalog.apps.display().to_string())
                        .with_path(config.catalog.apps.clone()),
                ],
            );
        }
    };
    let (entries, errors) = match catalog.expand_collecting() {
        Ok(entries) => entries,
        Err(error) => {
            return (
                Vec::new(),
                vec![
                    Finding::new(STAGE, error.to_string())
                        .with_subject(config.catalog.apps.display().to_string())
                        .with_path(config.catalog.apps.clone()),
                ],
            );
        }
    };
    let mut findings: Vec<Finding> = errors
        .into_iter()
        .map(|error| {
            Finding::new(STAGE, error.to_string())
                .with_subject(config.catalog.apps.display().to_string())
                .with_path(config.catalog.apps.clone())
        })
        .collect();
    findings.sort();
    let mut plans = Vec::new();
    for entry in entries {
        let selected_by_app =
            filters.apps.is_empty() || filters.apps.iter().any(|name| name == &entry.name);
        if !selected_by_app || !worktree::matches_path_filters(root, &entry.source, &filters.paths)
        {
            continue;
        }
        let source_root = root.join(&entry.source);
        if source_root.join("Chart.yaml").is_file() || !is_kustomization(&source_root) {
            continue;
        }
        let kind_overlay = entry.source.join("overlays/kind");
        let kind_dir = if is_kustomization(&root.join(&kind_overlay)) {
            kind_overlay
        } else {
            entry.source.clone()
        };
        plans.push(KustomizeProfilePlan {
            prod_dir: entry.source.clone(),
            kind_dir,
            entry,
        });
    }
    (plans, findings)
}

fn kustomization_file(root: &Path, directory: &Path) -> PathBuf {
    let yaml = directory.join("kustomization.yaml");
    if root.join(&yaml).is_file() {
        yaml
    } else {
        directory.join("kustomization.yml")
    }
}

fn is_kustomization(directory: &Path) -> bool {
    directory.join("kustomization.yaml").is_file() || directory.join("kustomization.yml").is_file()
}

fn profile_units(
    plans: &[KustomizeProfilePlan],
    outputs: &BTreeMap<PathBuf, String>,
) -> Vec<RenderedUnit> {
    let mut units = Vec::new();
    for plan in plans {
        if let Some(raw_yaml) = outputs.get(&plan.prod_dir) {
            units.push(plan.unit(Profile::Prod, raw_yaml));
        }
        if let Some(raw_yaml) = outputs.get(&plan.kind_dir) {
            units.push(plan.unit(Profile::Kind, raw_yaml));
        }
    }
    units
}

/// Builds one Kustomization directory on demand for a policy prerequisite.
///
/// # Errors
///
/// Returns a formatted command failure message when `kustomize build` fails.
pub(crate) async fn build_directory(
    root: &Path,
    directory: &Path,
    runner: &dyn CommandRunner,
) -> Result<String, String> {
    let spec = CommandSpec::new(Tool::Kustomize)
        .arg("build")
        .arg(display_directory(directory))
        .cwd(root)
        .timeout(BUILD_TIMEOUT);
    runner
        .run(spec)
        .await
        .map(|output| output.stdout)
        .map_err(|error| describe_command_error(&error, "kustomize"))
}

async fn build_kustomizations(
    root: &Path,
    kustomizations: Vec<Kustomization>,
    runner: &Arc<dyn CommandRunner>,
) -> Vec<BuildOutcome> {
    let outcomes = stream::iter(kustomizations.into_iter().enumerate())
        .map(|(index, kustomization)| {
            let runner = Arc::clone(runner);
            let root = root.to_path_buf();
            async move {
                let spec = CommandSpec::new(Tool::Kustomize)
                    .arg("build")
                    .arg(display_directory(&kustomization.directory))
                    .cwd(root.as_path())
                    .timeout(BUILD_TIMEOUT);
                let result = runner.run(spec).await;
                BuildOutcome {
                    index,
                    kustomization,
                    result,
                }
            }
        })
        .buffer_unordered(BUILD_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    let mut outcomes = outcomes;
    outcomes.sort_by_key(|outcome| outcome.index);
    outcomes
}

fn record_build_outcomes(
    outcomes: Vec<BuildOutcome>,
    rendered_dir: &Path,
    report: &mut Report,
) -> RecordedBuilds {
    let mut recorded = RecordedBuilds::default();
    for outcome in outcomes {
        let display = display_directory(&outcome.kustomization.directory);
        match outcome.result {
            Ok(output) => {
                let filename = format!("kustomize-{:03}.yaml", outcome.index);
                let path = rendered_dir.join(&filename);
                if let Err(error) = std::fs::write(&path, output.stdout.as_bytes()) {
                    report.add(
                        Finding::new(
                            STAGE,
                            format!("failed to write temporary render {filename}: {error}"),
                        )
                        .with_subject(format!("kustomization {display}"))
                        .with_path(outcome.kustomization.file.clone()),
                    );
                } else {
                    recorded.mappings.insert(filename, display);
                }
                recorded.outputs.insert(
                    outcome.kustomization.directory.clone(),
                    output.stdout.clone(),
                );
                recorded.kustomizations.push(KustomizationOutput {
                    directory: outcome.kustomization.directory,
                    file: outcome.kustomization.file,
                    raw_yaml: output.stdout,
                });
            }
            Err(error) => {
                let message = describe_command_error(&error, "kustomize");
                report.add(
                    Finding::new(STAGE, format!("kustomize build failed:\n{message}"))
                        .with_subject(format!("kustomization {display}"))
                        .with_path(outcome.kustomization.file),
                );
            }
        }
    }
    recorded
}

async fn validate_rendered_outputs(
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

fn display_directory(directory: &Path) -> String {
    if directory.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        directory.display().to_string()
    }
}

struct BuildOutcome {
    index: usize,
    kustomization: Kustomization,
    result: Result<CommandOutput, CommandError>,
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::ExitStatus;
    use std::sync::Arc;

    use astrarium_test_support::FakeCommandRunner;
    use astrarium_toolchain::command::CommandError;

    use super::{Kustomization, discover_kustomizations, run, run_stage};
    use crate::check::StageFilters;
    use crate::render::Profile;
    use crate::tools::{AvailableTools, MissingTools};

    fn write_kustomization(root: &Path, relative: &str) {
        let directory = root.join(relative);
        std::fs::create_dir_all(&directory).expect("kustomization directory");
        std::fs::write(
            directory.join("kustomization.yaml"),
            "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n",
        )
        .expect("kustomization");
    }

    fn failure_status() -> ExitStatus {
        std::process::Command::new("sh")
            .args(["-c", "exit 1"])
            .status()
            .expect("failure status")
    }

    #[tokio::test]
    async fn builds_all_kustomizations_and_validates_rendered_output() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_kustomization(directory.path(), "alpha");
        write_kustomization(directory.path(), "beta");
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_output_for(
            "alpha",
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n",
        );
        runner.push_output_for(
            "beta",
            "apiVersion: v1\nkind: Service\nmetadata:\n  name: b\n",
        );

        let report = run(
            directory.path(),
            &StageFilters::default(),
            runner.clone(),
            &AvailableTools,
        )
        .await;
        assert!(!report.has_findings(), "{report}");
        assert_eq!(report.checks, 2);

        let calls = runner.calls();
        let builds: Vec<_> = calls
            .iter()
            .filter(|call| call.program == "kustomize")
            .collect();
        assert_eq!(builds.len(), 2);
        for call in &builds {
            assert_eq!(call.args[0], "build");
            assert_eq!(call.cwd.as_deref(), Some(directory.path()));
            assert!(call.timeout.is_some());
        }
        let kubeconform = calls
            .iter()
            .find(|call| call.program == "kubeconform")
            .expect("kubeconform call");
        assert_eq!(kubeconform.tool(), None);
        assert_eq!(
            &kubeconform.args[..3],
            ["-strict", "-ignore-missing-schemas", "-cache"]
        );
        assert_ne!(kubeconform.args[3], "");
        assert!(!kubeconform.args.iter().any(|arg| arg == "-summary"));
        assert!(
            kubeconform
                .args
                .iter()
                .any(|arg| arg == "kustomize-000.yaml")
        );
        assert!(
            kubeconform
                .args
                .iter()
                .any(|arg| arg == "kustomize-001.yaml")
        );
        assert!(kubeconform.cwd.is_some());
        assert!(kubeconform.timeout.is_some());
    }

    #[tokio::test]
    async fn translates_kubeconform_filenames_to_source_directories() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_kustomization(directory.path(), "alpha");
        write_kustomization(directory.path(), "beta");
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_output_for("alpha", "");
        runner.push_output_for("beta", "");
        runner.push_error_for(
            "kustomize-000.yaml",
            CommandError::Failed {
                command: "kubeconform".to_owned(),
                status: failure_status(),
                stdout: "kustomize-001.yaml - Service b is invalid\n".to_owned(),
                stderr: String::new(),
            },
        );

        let report = run(
            directory.path(),
            &StageFilters::default(),
            runner,
            &AvailableTools,
        )
        .await;
        assert_eq!(report.findings.len(), 1);
        let finding = &report.findings[0];
        assert_eq!(finding.subject.as_deref(), Some("kubeconform"));
        assert!(finding.message.contains("beta - Service b is invalid"));
        assert!(!finding.message.contains("kustomize-001.yaml"));
    }

    #[tokio::test]
    async fn continues_kubeconform_after_build_failures() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_kustomization(directory.path(), "alpha");
        write_kustomization(directory.path(), "broken");
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_output_for("alpha", "apiVersion: v1\nkind: ConfigMap\n");
        runner.push_error_for(
            "broken",
            CommandError::Failed {
                command: "kustomize build broken".to_owned(),
                status: failure_status(),
                stdout: String::new(),
                stderr: "accumulation error: broken resource".to_owned(),
            },
        );
        runner.push_error_for(
            "kustomize-000.yaml",
            CommandError::Failed {
                command: "kubeconform".to_owned(),
                status: failure_status(),
                stdout: "kustomize-000.yaml - ConfigMap is invalid\n".to_owned(),
                stderr: String::new(),
            },
        );

        let report = run(
            directory.path(),
            &StageFilters::default(),
            runner.clone(),
            &AvailableTools,
        )
        .await;
        assert_eq!(report.checks, 2);
        assert_eq!(report.findings.len(), 2);
        assert!(report.findings.iter().any(|finding| {
            finding
                .subject
                .as_deref()
                .is_some_and(|subject| subject.contains("kustomization broken"))
                && finding.message.contains("broken resource")
        }));
        assert!(report.findings.iter().any(|finding| {
            finding.subject.as_deref() == Some("kubeconform")
                && finding.message.contains("alpha - ConfigMap is invalid")
        }));
        assert!(
            runner
                .calls()
                .iter()
                .any(|call| call.program == "kubeconform")
        );
    }

    #[test]
    fn discovers_and_filters_kustomizations() {
        let directory = tempfile::tempdir().expect("tempdir");
        write_kustomization(directory.path(), "monitoring");
        write_kustomization(directory.path(), "monitoring/prometheus");
        write_kustomization(directory.path(), "grafana");
        let all = discover_kustomizations(directory.path(), &StageFilters::default())
            .expect("kustomizations");
        assert_eq!(
            all,
            vec![
                Kustomization {
                    directory: std::path::PathBuf::from("grafana"),
                    file: std::path::PathBuf::from("grafana/kustomization.yaml"),
                },
                Kustomization {
                    directory: std::path::PathBuf::from("monitoring"),
                    file: std::path::PathBuf::from("monitoring/kustomization.yaml"),
                },
                Kustomization {
                    directory: std::path::PathBuf::from("monitoring/prometheus"),
                    file: std::path::PathBuf::from("monitoring/prometheus/kustomization.yaml"),
                },
            ]
        );
        let filtered = discover_kustomizations(
            directory.path(),
            &StageFilters {
                paths: vec![std::path::PathBuf::from("monitoring")],
                apps: Vec::new(),
            },
        )
        .expect("filtered kustomizations");
        assert_eq!(
            filtered,
            vec![
                Kustomization {
                    directory: std::path::PathBuf::from("monitoring"),
                    file: std::path::PathBuf::from("monitoring/kustomization.yaml"),
                },
                Kustomization {
                    directory: std::path::PathBuf::from("monitoring/prometheus"),
                    file: std::path::PathBuf::from("monitoring/prometheus/kustomization.yaml"),
                },
            ]
        );
    }

    #[tokio::test]
    async fn reports_invalid_outputs_from_every_kubeconform_batch() {
        let directory = tempfile::tempdir().expect("tempdir");
        for index in 0..10 {
            write_kustomization(directory.path(), &format!("app-{index:02}"));
        }
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_error_for(
            "kustomize-000.yaml",
            CommandError::Failed {
                command: "kubeconform".to_owned(),
                status: failure_status(),
                stdout: "kustomize-000.yaml - ConfigMap a is invalid\n".to_owned(),
                stderr: String::new(),
            },
        );
        runner.push_error_for(
            "kustomize-008.yaml",
            CommandError::Failed {
                command: "kubeconform".to_owned(),
                status: failure_status(),
                stdout: "kustomize-009.yaml - Service j is invalid\n".to_owned(),
                stderr: String::new(),
            },
        );
        let report = run(
            directory.path(),
            &StageFilters::default(),
            runner.clone(),
            &AvailableTools,
        )
        .await;
        assert_eq!(report.checks, 10);
        assert_eq!(report.findings.len(), 2, "{report}");
        assert!(
            report
                .findings
                .iter()
                .any(|finding| { finding.message.contains("app-00 - ConfigMap a is invalid") })
        );
        assert!(
            report
                .findings
                .iter()
                .any(|finding| { finding.message.contains("app-09 - Service j is invalid") })
        );
        let kubeconform_calls: Vec<_> = runner
            .calls()
            .into_iter()
            .filter(|call| call.program == "kubeconform")
            .collect();
        assert_eq!(kubeconform_calls.len(), 2);
        for call in &kubeconform_calls {
            assert!(call.args.iter().any(|arg| arg == "-cache"));
            assert!(!call.args.iter().any(|arg| arg == "-summary"));
        }
    }

    #[tokio::test]
    async fn reports_the_discovered_yml_kustomization_path() {
        let directory = tempfile::tempdir().expect("tempdir");
        let app = directory.path().join("app");
        std::fs::create_dir_all(&app).expect("directory");
        std::fs::write(app.join("kustomization.yml"), "resources: []\n").expect("yml");
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_error_for(
            "build",
            CommandError::Failed {
                command: "kustomize build app".to_owned(),
                status: failure_status(),
                stdout: String::new(),
                stderr: "broken yml kustomization".to_owned(),
            },
        );
        let report = run(
            directory.path(),
            &StageFilters::default(),
            runner,
            &AvailableTools,
        )
        .await;
        assert_eq!(report.findings.len(), 1);
        assert_eq!(
            report.findings[0].path,
            Some(std::path::PathBuf::from("app/kustomization.yml"))
        );
    }

    #[tokio::test]
    async fn missing_tools_emit_single_finding_and_skip_builds() {
        for (missing, expected_subject) in [
            (MissingTools::missing(&["kubeconform"]), "kubeconform"),
            (MissingTools::missing(&["kustomize"]), "kustomize"),
        ] {
            let directory = tempfile::tempdir().expect("tempdir");
            write_kustomization(directory.path(), "app");
            let runner = Arc::new(FakeCommandRunner::new());
            let report = run(
                directory.path(),
                &StageFilters::default(),
                runner.clone(),
                &missing,
            )
            .await;
            assert_eq!(report.checks, 0);
            assert_eq!(report.findings.len(), 1);
            assert_eq!(
                report.findings[0].subject.as_deref(),
                Some(expected_subject)
            );
            assert_eq!(runner.call_count(), 0);
        }
    }
    fn write_file(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent directory");
        }
        std::fs::write(path, contents).expect("fixture file");
    }

    #[tokio::test]
    async fn renders_kustomize_catalogue_profiles_and_reuses_builds() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write_kustomization(root, "mosquitto");
        write_kustomization(root, "mosquitto/overlays/kind");
        write_file(
            root,
            "apps/values.yaml",
            r"
projects:
  - name: mosquitto
    destinations:
      - namespace: mosquitto
applications:
  - name: mosquitto
    project: mosquitto
    destination:
      namespace: mosquitto
    source:
      path: mosquitto
",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        let kind_yaml = "apiVersion: batch/v1\nkind: Job\nmetadata:\n  name: mosquitto-e2e-probe\n";
        let prod_yaml = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: mosquitto\n";
        runner.push_output_for("mosquitto/overlays/kind", kind_yaml);
        runner.push_output_for("mosquitto", prod_yaml);
        let result = run_stage(
            root,
            &StageFilters::default(),
            runner.clone(),
            &AvailableTools,
            None,
        )
        .await;
        assert!(!result.report.has_findings(), "{:?}", result.report);
        assert_eq!(result.report.checks, 2);
        assert_eq!(result.kustomizations.len(), 2);
        let units: Vec<&str> = result
            .rendered
            .iter()
            .map(|unit| unit.subject.as_str())
            .collect();
        assert_eq!(units, vec!["app mosquitto (prod)", "app mosquitto (kind)"]);
        assert_eq!(result.rendered[0].profile, Profile::Prod);
        assert_eq!(result.rendered[0].app.as_deref(), Some("mosquitto"));
        assert_eq!(result.rendered[0].raw_yaml, prod_yaml);
        assert_eq!(result.rendered[1].profile, Profile::Kind);
        assert_eq!(result.rendered[1].raw_yaml, kind_yaml);
        let build_calls = runner
            .calls()
            .into_iter()
            .filter(|call| call.program == "kustomize")
            .count();
        assert_eq!(build_calls, 2, "each kustomization directory built once");
    }

    #[tokio::test]
    async fn reuses_the_source_build_for_kind_when_no_overlay_exists() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write_kustomization(root, "postgres");
        write_file(
            root,
            "apps/values.yaml",
            r"
projects:
  - name: proj
    destinations:
      - namespace: postgres
applications:
  - name: postgres
    project: proj
    source:
      path: postgres
",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        let prod_yaml = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: demo\n";
        runner.push_output_for("postgres", prod_yaml);
        let result = run_stage(
            root,
            &StageFilters::default(),
            runner.clone(),
            &AvailableTools,
            None,
        )
        .await;
        assert!(!result.report.has_findings(), "{:?}", result.report);
        assert_eq!(result.report.checks, 1);
        assert_eq!(result.rendered.len(), 2);
        assert_eq!(result.rendered[0].profile, Profile::Prod);
        assert_eq!(result.rendered[1].profile, Profile::Kind);
        assert_eq!(result.rendered[0].raw_yaml, prod_yaml);
        assert_eq!(result.rendered[1].raw_yaml, prod_yaml);
        assert_eq!(
            runner
                .calls()
                .into_iter()
                .filter(|call| call.program == "kustomize")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn reports_catalogue_errors_while_planning_kustomize_profiles() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        write_kustomization(root, "mosquitto");
        write_file(root, "apps/values.yaml", "applications: [\n");
        let runner = Arc::new(FakeCommandRunner::new());
        let result = run_stage(
            root,
            &StageFilters::default(),
            runner,
            &AvailableTools,
            None,
        )
        .await;
        assert!(
            result
                .report
                .findings
                .iter()
                .any(|finding| finding.message.contains("failed to parse catalogue")),
            "{:?}",
            result.report
        );
        assert!(result.report.checks >= 1);
    }
}
