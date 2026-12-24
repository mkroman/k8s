//! YAML syntax validation with batched `yamllint` invocations.
//!
//! Files are split into small batches so a failing batch stays within the
//! command runner's bounded error tail and diagnostics from every batch are
//! collected.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use astrarium_toolchain::command::CommandRunner;
use futures::stream::{self, StreamExt};

use crate::command::{describe_command_error, native_spec, preflight};
use crate::report::{Finding, Report};
use crate::tools::ToolProbe;
use crate::worktree;

/// Stage name used in findings.
pub const STAGE: &str = "yaml";

const TIMEOUT: Duration = Duration::from_secs(120);
/// Maximum number of files passed to one `yamllint` invocation.
const YAMLLINT_BATCH_SIZE: usize = 8;
/// Maximum number of concurrent `yamllint` batches.
const YAMLLINT_CONCURRENCY: usize = 4;

/// Filters discovered files to the plain YAML files checked by `yamllint`.
///
/// Helm templates and chart contents are excluded because they are validated by
/// Helm, and GitHub Actions workflows because they are validated by
/// `jactionlint`.
#[must_use]
pub fn filter_yaml_files(files: Vec<PathBuf>) -> Vec<PathBuf> {
    files
        .into_iter()
        .filter(|path| is_linted_yaml(path))
        .collect()
}

fn is_linted_yaml(path: &Path) -> bool {
    let extension = path.extension().and_then(|ext| ext.to_str());
    if !matches!(extension, Some("yaml" | "yml")) {
        return false;
    }
    if path
        .components()
        .any(|component| matches!(component.as_os_str().to_str(), Some("templates" | "charts")))
    {
        return false;
    }
    !path.starts_with(Path::new(".github/workflows"))
}

/// Runs the `yamllint` stage against the repository at `root`.
pub async fn run(root: &Path, runner: Arc<dyn CommandRunner>, probe: &dyn ToolProbe) -> Report {
    let mut report = Report::default();
    let files = match worktree::discover_files(root) {
        Ok(files) => filter_yaml_files(files),
        Err(error) => {
            report.checks = 1;
            report.add(Finding::new(STAGE, error.to_string()));
            return report;
        }
    };
    if files.is_empty() {
        return report;
    }
    let missing = preflight(probe, STAGE, &["yamllint"]);
    if !missing.is_empty() {
        for finding in missing {
            report.add(finding);
        }
        return report;
    }
    report.checks = files.len();
    let outcomes = stream::iter(
        files
            .chunks(YAMLLINT_BATCH_SIZE)
            .map(<[PathBuf]>::to_vec)
            .enumerate(),
    )
    .map(|(index, batch)| {
        let runner = Arc::clone(&runner);
        let root = root.to_path_buf();
        async move {
            let mut spec = native_spec("yamllint", TIMEOUT);
            spec.args.push("--no-warnings".to_owned());
            spec.args
                .extend(batch.iter().map(|file| file.display().to_string()));
            spec.cwd = Some(root);
            let result = runner.run(spec).await;
            (index, result)
        }
    })
    .buffer_unordered(YAMLLINT_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;
    let mut outcomes = outcomes;
    outcomes.sort_by_key(|(index, _)| *index);
    for (_, result) in outcomes {
        if let Err(error) = result {
            let message = describe_command_error(&error, "yamllint");
            report.add(Finding::new(STAGE, format!("yamllint failed:\n{message}")));
        }
    }
    report.sort_findings();
    report
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::ExitStatus;
    use std::sync::Arc;
    use std::time::Duration;

    use astrarium_test_support::FakeCommandRunner;
    use astrarium_toolchain::command::CommandError;

    use super::{filter_yaml_files, run};
    use crate::report::Report;
    use crate::tools::{AvailableTools, MissingTools};

    fn failure_status() -> ExitStatus {
        std::process::Command::new("sh")
            .args(["-c", "exit 1"])
            .status()
            .expect("failure status")
    }

    #[test]
    fn filters_templates_charts_and_workflows() {
        let files = vec![
            PathBuf::from("README.md"),
            PathBuf::from("chart/values.yaml"),
            PathBuf::from("chart/templates/configmap.yaml"),
            PathBuf::from("charts/dep/values.yml"),
            PathBuf::from("templates/top.yaml"),
            PathBuf::from(".github/workflows/ci.yaml"),
            PathBuf::from(".github/actions/ci/action.yml"),
            PathBuf::from("chadgpt/.argocd-source.yaml"),
            PathBuf::from("nested/values.yml"),
        ];
        assert_eq!(
            filter_yaml_files(files),
            vec![
                PathBuf::from("chart/values.yaml"),
                PathBuf::from(".github/actions/ci/action.yml"),
                PathBuf::from("chadgpt/.argocd-source.yaml"),
                PathBuf::from("nested/values.yml"),
            ]
        );
    }

    #[tokio::test]
    async fn runs_yamllint_from_the_root() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("values.yaml"), "a: 1\n").expect("yaml");
        let runner = Arc::new(FakeCommandRunner::new());
        let report = run(directory.path(), runner.clone(), &AvailableTools).await;
        assert!(!report.has_findings());
        assert_eq!(report.checks, 1);
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, "yamllint");
        assert_eq!(calls[0].tool(), None);
        assert_eq!(calls[0].args, vec!["--no-warnings", "values.yaml"]);
        assert_eq!(calls[0].cwd.as_deref(), Some(directory.path()));
        assert_eq!(calls[0].timeout, Some(Duration::from_secs(120)));
    }

    #[tokio::test]
    async fn aggregates_yamllint_failure_output() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("bad.yaml"), "a: [\n").expect("yaml");
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_error_for(
            "--no-warnings",
            CommandError::Failed {
                command: "yamllint --no-warnings bad.yaml".to_owned(),
                status: failure_status(),
                stdout: "bad.yaml\n  2:1 error syntax error\n".to_owned(),
                stderr: String::new(),
            },
        );
        let report = run(directory.path(), runner, &AvailableTools).await;
        assert_eq!(report.checks, 1);
        assert_eq!(report.findings.len(), 1);
        let finding = &report.findings[0];
        assert_eq!(finding.stage, "yaml");
        assert!(finding.message.contains("bad.yaml"));
        assert!(finding.message.contains("syntax error"));
    }

    #[tokio::test]
    async fn batches_yamllint_files_and_reports_every_failing_batch() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        let mut files = Vec::new();
        for index in 0..30 {
            let filename = format!("bad{index:02}.yaml");
            std::fs::write(root.join(&filename), "a: [\n").expect("bad yaml");
            files.push(filename);
        }
        let runner = Arc::new(FakeCommandRunner::new());
        for (needle, reported) in [
            ("bad00.yaml", "bad00.yaml"),
            ("bad08.yaml", "bad08.yaml"),
            ("bad16.yaml", "bad16.yaml"),
            ("bad24.yaml", "bad24.yaml"),
        ] {
            runner.push_error_for(
                needle,
                CommandError::Failed {
                    command: "yamllint --no-warnings".to_owned(),
                    status: failure_status(),
                    stdout: format!("{reported}\n  2:1 error syntax error\n"),
                    stderr: String::new(),
                },
            );
        }
        let report = run(root, runner.clone(), &AvailableTools).await;
        assert_eq!(report.checks, 30);
        assert_eq!(report.findings.len(), 4, "{report}");
        for filename in ["bad00.yaml", "bad08.yaml", "bad16.yaml", "bad24.yaml"] {
            assert!(
                report
                    .findings
                    .iter()
                    .any(|finding| finding.message.contains(filename)),
                "missing {filename} in {report}"
            );
        }
        let calls = runner.calls();
        assert_eq!(calls.len(), 4);
        let mut seen_files = Vec::new();
        for call in &calls {
            assert_eq!(call.args[0], "--no-warnings");
            let batch: Vec<&String> = call.args[1..].iter().collect();
            assert!(batch.len() <= 8, "oversized batch: {batch:?}");
            seen_files.extend(call.args[1..].iter().cloned());
        }
        seen_files.sort();
        assert_eq!(seen_files, files);
    }

    #[tokio::test]
    async fn passes_without_files_and_does_not_run_yamllint() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("notes.txt"), "not yaml\n").expect("text");
        let runner = Arc::new(FakeCommandRunner::new());
        let report: Report = run(directory.path(), runner.clone(), &AvailableTools).await;
        assert!(!report.has_findings());
        assert_eq!(report.checks, 0);
        assert_eq!(runner.call_count(), 0);
    }

    #[tokio::test]
    async fn missing_yamllint_emits_one_finding_and_skips_the_stage() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("values.yaml"), "a: 1\n").expect("yaml");
        let runner = Arc::new(FakeCommandRunner::new());
        let probe = MissingTools::missing(&["yamllint"]);
        let report = run(directory.path(), runner.clone(), &probe).await;
        assert_eq!(report.checks, 0);
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].subject.as_deref(), Some("yamllint"));
        assert_eq!(runner.call_count(), 0);
    }
}
