//! Validation orchestration across stages.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use astrarium_toolchain::command::CommandRunner;

use crate::helm::{self, RenderedUnit};
use crate::kustomize;
use crate::report::Report;
use crate::tools::ToolProbe;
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
}

impl Stage {
    /// Every implemented stage in deterministic execution order.
    pub const ALL: [Self; 3] = [Self::Yaml, Self::Kustomize, Self::Helm];

    /// Returns the lowercase stage name used in findings and summaries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Yaml => "yaml",
            Self::Kustomize => "kustomize",
            Self::Helm => "helm",
        }
    }
}

/// Optional local-inner-loop filters applied to discovery.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StageFilters {
    /// Restrict discovered charts and Kustomizations to paths under these.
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
    /// validation findings, and unknown `--app` filter findings. Missing-tool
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
/// Stages run concurrently and are independent; each stage continues after
/// failures in other targets.
pub async fn run(
    options: &CheckOptions,
    runner: Arc<dyn CommandRunner>,
    probe: &dyn ToolProbe,
) -> CheckOutcome {
    let run_yaml = options.stages.contains(&Stage::Yaml);
    let run_kustomize = options.stages.contains(&Stage::Kustomize);
    let run_helm = options.stages.contains(&Stage::Helm);
    let (yaml_report, kustomize_report, helm_result) = tokio::join!(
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
                    kustomize::run(&options.root, &options.filters, Arc::clone(&runner), probe)
                        .await,
                )
            } else {
                None
            }
        },
        async {
            if run_helm {
                Some(helm::run(&options.root, &options.filters, Arc::clone(&runner), probe).await)
            } else {
                None
            }
        },
    );

    let mut outcome = CheckOutcome::default();
    if let Some(report) = yaml_report {
        let note = empty_stage_note(&report, "No YAML files to lint.");
        merge_stage(&mut outcome, Stage::Yaml, report, note);
    }
    if let Some(report) = kustomize_report {
        let note = empty_stage_note(&report, "No Kustomizations found.");
        merge_stage(&mut outcome, Stage::Kustomize, report, note);
    }
    if let Some(result) = helm_result {
        let note = skipped_kustomize_note(&result.skipped_kustomize)
            .or_else(|| empty_stage_note(&result.report, "No Helm targets found."));
        outcome.rendered = result.rendered;
        outcome.skipped_kustomize = result.skipped_kustomize;
        merge_stage(&mut outcome, Stage::Helm, result.report, note);
    }
    outcome.report.sort_findings();
    outcome
}

fn empty_stage_note(report: &Report, note: &str) -> Option<String> {
    (report.checks == 0 && !report.has_findings()).then(|| note.to_owned())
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
                stages: Stage::ALL.to_vec(),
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
