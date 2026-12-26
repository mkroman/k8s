//! Validation orchestration across stages.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use astrarium_toolchain::command::CommandRunner;
use tempfile::Builder;

use crate::command::KubeconformCache;
use crate::helm::{self, RenderedUnit};
use crate::kustomize::{self, KustomizationOutput};
use crate::policies;
use crate::report::{Finding, Report};
use crate::tools::ToolProbe;
use crate::worktree;
use crate::yaml;

/// One implemented validation stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    /// YAML syntax validation.
    Yaml,
    /// Kustomize builds with `kubeconform`.
    Kustomize,
    /// Helm chart and catalogue profile rendering.
    Helm,
    /// Typed cross-resource policies over rendered outputs.
    Policies,
}

impl Stage {
    /// Every implemented stage in deterministic execution order.
    pub const ALL: [Self; 4] = [Self::Yaml, Self::Kustomize, Self::Helm, Self::Policies];

    /// Returns the lowercase stage name used in findings and summaries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Yaml => "yaml",
            Self::Kustomize => "kustomize",
            Self::Helm => "helm",
            Self::Policies => "policies",
        }
    }
}

/// Optional local-inner-loop filters applied to discovery.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StageFilters {
    /// Restrict Helm charts/catalogue sources and Kustomize targets to paths
    /// under these. Filters are lexically normalized relative to the repository
    /// root; invalid filters are rejected and unmatched valid filters are
    /// reported as findings. Does not apply to the `yaml` stage.
    pub paths: Vec<PathBuf>,
    /// Restrict catalogue application renders to these application names.
    pub apps: Vec<String>,
}

/// Options for one `repo-check check` invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckOptions {
    /// The repository root directory.
    pub root: PathBuf,
    /// The selected stages.
    pub stages: Vec<Stage>,
    /// Optional discovery filters.
    pub filters: StageFilters,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            stages: Stage::ALL.to_vec(),
            filters: StageFilters::default(),
        }
    }
}

/// Per-stage counts and notes for the terminal summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageSummary {
    /// The stage.
    pub stage: Stage,
    /// The number of planned or attempted checks.
    ///
    /// This includes profiles whose inputs failed early (for example a missing
    /// values file still counts all its planned profiles), catalogue and
    /// validation findings, e2e metadata findings, and unknown `--app`,
    /// invalid `--path` and unmatched `--path` filter findings. Missing-tool
    /// preflight is the exception: it intentionally reports `checks = 0`
    /// because the stage skipped its target loop without attempting any
    /// targets.
    pub checks: usize,
    /// The number of findings produced.
    pub findings: usize,
    /// An optional note about skipped or exceptional work.
    pub note: Option<String>,
}

/// The outcome of running the selected stages.
#[derive(Clone, Debug, Default)]
pub struct CheckOutcome {
    /// The aggregated report across all selected stages.
    pub report: Report,
    /// Per-stage summary information in execution order.
    pub summaries: Vec<StageSummary>,
    /// Every successful Helm render collected for downstream policies.
    pub rendered: Vec<RenderedUnit>,
    /// Every successful Kustomize catalogue profile render.
    pub kustomize_rendered: Vec<RenderedUnit>,
    /// Every successful worktree Kustomization build output.
    pub kustomization_outputs: Vec<KustomizationOutput>,
    /// Kustomize catalogue entries skipped by the Helm stage.
    pub skipped_kustomize: Vec<String>,
}

impl CheckOutcome {
    /// Returns the process exit code.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        self.report.exit_code()
    }

    /// Renders the stage summary, totals and grouped findings.
    #[must_use]
    pub fn render(&self) -> String {
        let mut output = String::new();
        for summary in &self.summaries {
            let status = if summary.findings == 0 {
                "ok".to_owned()
            } else {
                format!("{} issue(s)", summary.findings)
            };
            let _ = write!(
                output,
                "{}: {status} ({} check(s))",
                summary.stage.as_str(),
                summary.checks
            );
            if let Some(note) = &summary.note {
                output.push_str("; ");
                output.push_str(note);
            }
            output.push('\n');
        }
        let _ = writeln!(
            output,
            "Found {} issue(s) across {} check(s).",
            self.report.findings.len(),
            self.report.checks
        );
        if self.report.has_findings() {
            output.push('\n');
            let _ = write!(output, "{}", self.report);
        }
        output
    }
}

/// Runs the selected validation stages and aggregates every failure.
///
/// Stages run concurrently where they are independent. `policies` consumes
/// the rendered outputs of the Kustomize and Helm stages, so those render
/// stages also run as prerequisites when only `policies` is selected; their
/// summaries are annotated with `required by policies`. Failures in other
/// targets are collected and each stage continues.
pub async fn run(
    options: &CheckOptions,
    runner: Arc<dyn CommandRunner>,
    probe: &dyn ToolProbe,
) -> CheckOutcome {
    let selected_kustomize = options.stages.contains(&Stage::Kustomize);
    let selected_helm = options.stages.contains(&Stage::Helm);
    let selected_policies = options.stages.contains(&Stage::Policies);
    // Share one schema cache across the Kustomize and Helm stages so
    // kubeconform does not download schemas twice.
    let kubeconform_cache = Builder::new()
        .prefix("repo-check-kubeconform-cache-")
        .tempdir()
        .ok();
    let cache = kubeconform_cache
        .as_ref()
        .map(|directory| KubeconformCache::new(directory.path()));
    let (mut yaml_report, mut kustomize_result, mut helm_result) =
        run_render_stages(options, Arc::clone(&runner), probe, cache.as_ref()).await;

    let matched_policies = PathFilterMatches {
        kustomize: kustomize_result
            .as_ref()
            .map_or_else(BTreeSet::new, |result| result.matched_path_filters.clone()),
        helm: helm_result
            .as_ref()
            .map_or_else(BTreeSet::new, |result| result.matched_path_filters.clone()),
    };
    let owner_stage = filter_owner_stage(&options.stages);
    let mut filter_findings =
        path_filter_findings(&options.filters, &options.stages, &matched_policies);
    if owner_stage != Stage::Policies {
        apply_render_filter_findings(
            owner_stage,
            &mut filter_findings,
            &mut yaml_report,
            &mut kustomize_result,
            &mut helm_result,
        );
    }

    let policy_report = if selected_policies {
        Some(
            run_policy_stage(
                options,
                &filter_findings,
                Arc::clone(&runner),
                probe,
                helm_result.as_ref(),
                kustomize_result.as_ref(),
            )
            .await,
        )
    } else {
        None
    };

    let mut outcome = CheckOutcome::default();
    merge_run_stages(
        &mut outcome,
        RunStageFlags {
            kustomize_selected: selected_kustomize,
            helm_selected: selected_helm,
        },
        yaml_report,
        kustomize_result,
        helm_result,
        policy_report,
    );
    outcome.report.sort_findings();
    outcome
}

async fn run_render_stages(
    options: &CheckOptions,
    runner: Arc<dyn CommandRunner>,
    probe: &dyn ToolProbe,
    cache: Option<&KubeconformCache>,
) -> (
    Option<Report>,
    Option<kustomize::KustomizeStageResult>,
    Option<helm::HelmStageResult>,
) {
    let run_yaml = options.stages.contains(&Stage::Yaml);
    let selected_kustomize = options.stages.contains(&Stage::Kustomize);
    let selected_helm = options.stages.contains(&Stage::Helm);
    let selected_policies = options.stages.contains(&Stage::Policies);
    let run_kustomize = selected_kustomize || selected_policies;
    let run_helm = selected_helm || selected_policies;
    let (yaml_report, kustomize_result, helm_result) = tokio::join!(
        async {
            if run_yaml {
                Some(yaml::run(&options.root, Arc::clone(&runner), probe).await)
            } else {
                None
            }
        },
        async {
            if run_kustomize {
                Some(
                    kustomize::run_stage(
                        &options.root,
                        &options.filters,
                        Arc::clone(&runner),
                        probe,
                        cache,
                    )
                    .await,
                )
            } else {
                None
            }
        },
        async {
            if run_helm {
                Some(
                    helm::run_with_cache(
                        &options.root,
                        &options.filters,
                        Arc::clone(&runner),
                        probe,
                        cache,
                    )
                    .await,
                )
            } else {
                None
            }
        },
    );
    (yaml_report, kustomize_result, helm_result)
}

#[derive(Clone, Copy)]
struct RunStageFlags {
    kustomize_selected: bool,
    helm_selected: bool,
}

fn apply_render_filter_findings(
    owner_stage: Stage,
    filter_findings: &mut Vec<Finding>,
    yaml_report: &mut Option<Report>,
    kustomize_result: &mut Option<kustomize::KustomizeStageResult>,
    helm_result: &mut Option<helm::HelmStageResult>,
) {
    if filter_findings.is_empty() {
        return;
    }
    let count = filter_findings.len();
    match owner_stage {
        Stage::Yaml => {
            if let Some(report) = yaml_report.as_mut() {
                report.checks += count;
                report.findings.extend(std::mem::take(filter_findings));
            }
        }
        Stage::Kustomize => {
            if let Some(result) = kustomize_result.as_mut() {
                result.report.checks += count;
                result
                    .report
                    .findings
                    .extend(std::mem::take(filter_findings));
            }
        }
        Stage::Helm => {
            if let Some(result) = helm_result.as_mut() {
                result.report.checks += count;
                result
                    .report
                    .findings
                    .extend(std::mem::take(filter_findings));
            }
        }
        Stage::Policies => {}
    }
}

async fn run_policy_stage(
    options: &CheckOptions,
    filter_findings: &[Finding],
    runner: Arc<dyn CommandRunner>,
    probe: &dyn ToolProbe,
    helm_result: Option<&helm::HelmStageResult>,
    kustomize_result: Option<&kustomize::KustomizeStageResult>,
) -> Report {
    let helm_rendered = helm_result.map_or(&[][..], |result| result.rendered.as_slice());
    let kustomize_rendered = kustomize_result.map_or(&[][..], |result| result.rendered.as_slice());
    let kustomization_outputs =
        kustomize_result.map_or(&[][..], |result| result.kustomizations.as_slice());
    let mut report = policies::run(
        &options.root,
        &options.filters,
        helm_rendered,
        kustomize_rendered,
        kustomization_outputs,
        runner,
        probe,
    )
    .await;
    if !filter_findings.is_empty() {
        report.checks += filter_findings.len();
        report.findings.extend(filter_findings.iter().cloned());
    }
    report
}

fn merge_run_stages(
    outcome: &mut CheckOutcome,
    flags: RunStageFlags,
    yaml_report: Option<Report>,
    kustomize_result: Option<kustomize::KustomizeStageResult>,
    helm_result: Option<helm::HelmStageResult>,
    policy_report: Option<Report>,
) {
    if let Some(report) = yaml_report {
        let note = empty_stage_note(&report, "No YAML files to lint.");
        merge_stage(outcome, Stage::Yaml, report, note);
    }
    if let Some(result) = kustomize_result {
        let note = prerequisite_note(
            empty_stage_note(&result.report, "No Kustomizations found."),
            !flags.kustomize_selected,
        );
        outcome.kustomize_rendered = result.rendered;
        outcome.kustomization_outputs = result.kustomizations;
        merge_stage(outcome, Stage::Kustomize, result.report, note);
    }
    if let Some(result) = helm_result {
        let base_note = skipped_kustomize_note(&result.skipped_kustomize)
            .or_else(|| empty_stage_note(&result.report, "No Helm targets found."));
        let note = prerequisite_note(base_note, !flags.helm_selected);
        outcome.rendered = result.rendered;
        outcome.skipped_kustomize = result.skipped_kustomize;
        merge_stage(outcome, Stage::Helm, result.report, note);
    }
    if let Some(report) = policy_report {
        let note = empty_stage_note(&report, "No policy targets evaluated.");
        merge_stage(outcome, Stage::Policies, report, note);
    }
}

/// Matched path-filter indexes returned by the target-scoped stages.
struct PathFilterMatches {
    kustomize: BTreeSet<usize>,
    helm: BTreeSet<usize>,
}

fn filter_owner_stage(stages: &[Stage]) -> Stage {
    if stages.contains(&Stage::Helm) {
        Stage::Helm
    } else if stages.contains(&Stage::Kustomize) {
        Stage::Kustomize
    } else if stages.contains(&Stage::Policies) {
        Stage::Policies
    } else {
        Stage::Yaml
    }
}

fn path_filter_findings(
    filters: &StageFilters,
    stages: &[Stage],
    matched: &PathFilterMatches,
) -> Vec<Finding> {
    let stage = filter_owner_stage(stages);
    let mut findings = Vec::new();
    let mut valid = Vec::new();
    for (index, raw) in filters.paths.iter().enumerate() {
        match worktree::normalize_path_filter(raw) {
            Ok(_) => valid.push((index, raw)),
            Err(error) => findings.push(
                Finding::new(
                    stage.as_str(),
                    format!("invalid --path {}: {error}", raw.display()),
                )
                .with_subject(format!("--path {}", raw.display())),
            ),
        }
    }
    let policies = stages.contains(&Stage::Policies);
    let includes_helm = stages.contains(&Stage::Helm) || policies;
    let includes_kustomize = stages.contains(&Stage::Kustomize) || policies;
    let scope = match (includes_helm, includes_kustomize) {
        (true, true) => Some("Helm or Kustomize targets"),
        (true, false) => Some("Helm targets"),
        (false, true) => Some("Kustomize targets"),
        (false, false) => None,
    };
    if let Some(scope) = scope {
        for (index, raw) in valid {
            if !matched.kustomize.contains(&index) && !matched.helm.contains(&index) {
                findings.push(
                    Finding::new(
                        stage.as_str(),
                        format!("no {scope} match --path {}", raw.display()),
                    )
                    .with_subject(format!("--path {}", raw.display())),
                );
            }
        }
    }
    findings
}

fn empty_stage_note(report: &Report, note: &str) -> Option<String> {
    (report.checks == 0 && !report.has_findings()).then(|| note.to_owned())
}

fn prerequisite_note(note: Option<String>, prerequisite: bool) -> Option<String> {
    match (note, prerequisite) {
        (Some(note), true) => Some(format!("{note}; required by policies")),
        (None, true) => Some("required by policies".to_owned()),
        (note, false) => note,
    }
}

fn merge_stage(outcome: &mut CheckOutcome, stage: Stage, report: Report, note: Option<String>) {
    outcome.summaries.push(StageSummary {
        stage,
        checks: report.checks,
        findings: report.findings.len(),
        note,
    });
    outcome.report.merge(report);
}

fn skipped_kustomize_note(skipped: &[String]) -> Option<String> {
    if skipped.is_empty() {
        return None;
    }
    let noun = if skipped.len() == 1 {
        "entry"
    } else {
        "entries"
    };
    Some(format!(
        "skipped {} Kustomize catalogue {noun} in helm stage: {}",
        skipped.len(),
        skipped.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use astrarium_test_support::FakeCommandRunner;

    use super::{CheckOptions, Stage, StageFilters, run};
    use crate::report::{Finding, Report};
    use crate::tools::AvailableTools;

    #[tokio::test]
    async fn runs_selected_stages_and_summarises_checks() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(directory.path().join("apps")).expect("apps directory");
        std::fs::write(
            directory.path().join("apps/values.yaml"),
            "applications: []\napplicationSets: []\n",
        )
        .expect("catalogue");
        let runner = Arc::new(FakeCommandRunner::new());
        let outcome = run(
            &CheckOptions {
                root: directory.path().to_path_buf(),
                stages: vec![Stage::Yaml, Stage::Kustomize, Stage::Helm],
                filters: StageFilters::default(),
            },
            runner,
            &AvailableTools,
        )
        .await;
        assert!(!outcome.report.has_findings(), "{}", outcome.render());
        assert_eq!(outcome.exit_code(), 0);
        assert_eq!(outcome.summaries.len(), 3);
        assert_eq!(outcome.summaries[0].stage, Stage::Yaml);
        assert_eq!(outcome.summaries[0].checks, 1);
        assert_eq!(outcome.summaries[1].stage, Stage::Kustomize);
        assert_eq!(outcome.summaries[1].checks, 0);
        assert_eq!(outcome.summaries[2].stage, Stage::Helm);
        assert_eq!(outcome.summaries[2].checks, 0);
        let rendered = outcome.render();
        assert!(rendered.contains("yaml: ok (1 check(s))"));
        assert!(rendered.contains("kustomize: ok (0 check(s)); No Kustomizations found."));
        assert!(rendered.contains("helm: ok (0 check(s)); No Helm targets found."));
        assert!(rendered.contains("Found 0 issue(s) across 1 check(s)."));
    }

    fn write(root: &std::path::Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent directory");
        }
        std::fs::write(path, contents).expect("fixture file");
    }

    fn helm_fixture(root: &std::path::Path) {
        write(
            root,
            "apps/values.yaml",
            "applications: []\napplicationSets: []\n",
        );
        for chart in ["grafana", "monitoring"] {
            write(
                root,
                &format!("{chart}/Chart.yaml"),
                &format!("apiVersion: v2\nname: {chart}\nversion: 0.1.0\n"),
            );
            write(
                root,
                &format!("{chart}/templates/configmap.yaml"),
                "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: demo\n",
            );
        }
    }

    #[tokio::test]
    async fn path_filters_normalize_in_root_parent_components() {
        let directory = tempfile::tempdir().expect("tempdir");
        helm_fixture(directory.path());
        let runner = Arc::new(FakeCommandRunner::new());
        let outcome = run(
            &CheckOptions {
                root: directory.path().to_path_buf(),
                stages: vec![Stage::Helm],
                filters: StageFilters {
                    paths: vec![std::path::PathBuf::from("monitoring/../grafana")],
                    apps: Vec::new(),
                },
            },
            runner,
            &AvailableTools,
        )
        .await;
        assert!(!outcome.report.has_findings(), "{}", outcome.render());
        assert_eq!(outcome.report.checks, 1);
        assert_eq!(outcome.rendered.len(), 1);
        assert_eq!(outcome.rendered[0].subject, "chart grafana (default)");
    }

    #[tokio::test]
    async fn unmatched_and_invalid_path_filters_are_findings_with_checks() {
        let directory = tempfile::tempdir().expect("tempdir");
        helm_fixture(directory.path());
        let runner = Arc::new(FakeCommandRunner::new());
        let unmatched = run(
            &CheckOptions {
                root: directory.path().to_path_buf(),
                stages: vec![Stage::Helm],
                filters: StageFilters {
                    paths: vec![std::path::PathBuf::from("nonexistent-dir")],
                    apps: Vec::new(),
                },
            },
            runner.clone(),
            &AvailableTools,
        )
        .await;
        assert_eq!(unmatched.exit_code(), 1);
        assert_eq!(unmatched.report.checks, 1);
        assert_eq!(unmatched.report.findings.len(), 1);
        assert_eq!(
            unmatched.report.findings[0].subject.as_deref(),
            Some("--path nonexistent-dir")
        );
        assert!(
            unmatched.report.findings[0]
                .message
                .contains("no Helm targets match --path nonexistent-dir")
        );
        assert!(
            unmatched
                .render()
                .contains("Found 1 issue(s) across 1 check(s).")
        );

        let invalid = run(
            &CheckOptions {
                root: directory.path().to_path_buf(),
                stages: vec![Stage::Helm],
                filters: StageFilters {
                    paths: vec![std::path::PathBuf::from("../../etc")],
                    apps: Vec::new(),
                },
            },
            runner,
            &AvailableTools,
        )
        .await;
        assert_eq!(invalid.exit_code(), 1);
        assert_eq!(invalid.report.checks, 1);
        assert_eq!(invalid.report.findings.len(), 1);
        assert!(
            invalid.report.findings[0]
                .message
                .contains("path filter escapes the repository root")
        );
    }

    #[tokio::test]
    async fn yaml_stage_ignores_valid_path_filters_but_rejects_invalid_ones() {
        let directory = tempfile::tempdir().expect("tempdir");
        write(directory.path(), "values.yaml", "a: 1\n");
        let runner = Arc::new(FakeCommandRunner::new());
        let ignored = run(
            &CheckOptions {
                root: directory.path().to_path_buf(),
                stages: vec![Stage::Yaml],
                filters: StageFilters {
                    paths: vec![std::path::PathBuf::from("nonexistent-dir")],
                    apps: Vec::new(),
                },
            },
            runner.clone(),
            &AvailableTools,
        )
        .await;
        assert!(!ignored.report.has_findings(), "{}", ignored.render());
        assert_eq!(ignored.exit_code(), 0);
        assert_eq!(ignored.report.checks, 1);

        let invalid = run(
            &CheckOptions {
                root: directory.path().to_path_buf(),
                stages: vec![Stage::Yaml],
                filters: StageFilters {
                    paths: vec![std::path::PathBuf::from("/absolute/path")],
                    apps: Vec::new(),
                },
            },
            runner,
            &AvailableTools,
        )
        .await;
        assert_eq!(invalid.exit_code(), 1);
        assert_eq!(invalid.report.checks, 2);
        assert_eq!(invalid.report.findings.len(), 1);
        assert!(
            invalid.report.findings[0]
                .message
                .contains("path filter must be relative")
        );
    }

    #[tokio::test]
    async fn shares_kubeconform_schema_cache_between_kustomize_and_helm() {
        let directory = tempfile::tempdir().expect("tempdir");
        helm_fixture(directory.path());
        write(
            directory.path(),
            "kustomized/kustomization.yaml",
            "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n",
        );
        let runner = Arc::new(FakeCommandRunner::new());
        let outcome = run(
            &CheckOptions {
                root: directory.path().to_path_buf(),
                stages: vec![Stage::Kustomize, Stage::Helm],
                filters: StageFilters::default(),
            },
            runner.clone(),
            &AvailableTools,
        )
        .await;
        assert!(!outcome.report.has_findings(), "{}", outcome.render());
        let kubeconform_calls: Vec<_> = runner
            .calls()
            .into_iter()
            .filter(|call| call.program == "kubeconform")
            .collect();
        assert!(kubeconform_calls.len() >= 2);
        let caches: std::collections::BTreeSet<String> = kubeconform_calls
            .iter()
            .map(|call| {
                let index = call
                    .args
                    .iter()
                    .position(|arg| arg == "-cache")
                    .expect("cache flag");
                call.args[index + 1].clone()
            })
            .collect();
        assert_eq!(caches.len(), 1, "cache not shared: {caches:?}");
    }

    #[test]
    fn report_rendering_aggregates_findings_and_exit_code() {
        let mut report = Report::new();
        report.checks = 4;
        report.add(
            Finding::new("helm", "lint failed")
                .with_subject("app demo (prod)")
                .with_path(std::path::PathBuf::from("demo/Chart.yaml")),
        );
        assert_eq!(report.exit_code(), 1);
        assert!(report.to_string().contains("Findings (1):"));
        assert!(report.to_string().contains("path: demo/Chart.yaml"));
    }

    #[test]
    fn outcome_rendering_includes_stage_notes_findings_and_exit_code() {
        let mut outcome = super::CheckOutcome::default();
        outcome.report.checks = 1;
        outcome.report.add(Finding::new("yaml", "syntax error"));
        outcome.summaries.push(super::StageSummary {
            stage: Stage::Yaml,
            checks: 1,
            findings: 1,
            note: Some("extra context".to_owned()),
        });
        assert_eq!(outcome.exit_code(), 1);
        let rendered = outcome.render();
        assert!(rendered.contains("yaml: 1 issue(s) (1 check(s)); extra context"));
        assert!(rendered.contains("Found 1 issue(s) across 1 check(s)."));
        assert!(rendered.contains("Findings (1):"));
    }
}
