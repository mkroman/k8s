//! Kustomize build and `kubeconform` validation stage.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use astrarium_toolchain::command::{CommandError, CommandOutput, CommandRunner, CommandSpec, Tool};
use futures::stream::{self, StreamExt};
use tempfile::Builder;

use crate::check::StageFilters;
use crate::command::{describe_command_error, kubeconform_failure, kubeconform_spec};
use crate::report::{Finding, Report};
use crate::worktree;

/// Stage name used in findings.
pub const STAGE: &str = "kustomize";

const BUILD_TIMEOUT: Duration = Duration::from_secs(300);
const BUILD_CONCURRENCY: usize = 8;

/// Discovers Kustomization directories below `root`, optionally filtered.
///
/// # Errors
///
/// Returns a [`worktree::WorktreeError`] when repository discovery fails.
pub fn discover_kustomizations(
    root: &Path,
    filters: &StageFilters,
) -> Result<Vec<PathBuf>, worktree::WorktreeError> {
    let files = worktree::discover_files(root)?;
    let mut directories: Vec<PathBuf> = files
        .into_iter()
        .filter(|path| {
            matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some("kustomization.yaml" | "kustomization.yml")
            )
        })
        .filter_map(|path| path.parent().map(Path::to_path_buf))
        .filter(|directory| worktree::matches_path_filters(root, directory, &filters.paths))
        .collect();
    directories.sort();
    directories.dedup();
    Ok(directories)
}

/// Runs the Kustomize build and `kubeconform` stage against `root`.
pub async fn run(root: &Path, filters: &StageFilters, runner: Arc<dyn CommandRunner>) -> Report {
    let mut report = Report::default();
    let directories = match discover_kustomizations(root, filters) {
        Ok(directories) => directories,
        Err(error) => {
            report.add(Finding::new(STAGE, error.to_string()));
            return report;
        }
    };
    if directories.is_empty() {
        println!("No Kustomizations found.");
        return report;
    }
    let temporary = match Builder::new().prefix("repo-check-kustomize-").tempdir() {
        Ok(temporary) => temporary,
        Err(error) => {
            report.add(Finding::new(
                STAGE,
                format!("failed to create temporary directory: {error}"),
            ));
            return report;
        }
    };
    report.checks = directories.len();

    let outcomes = stream::iter(directories.into_iter().enumerate())
        .map(|(index, directory)| {
            let runner = Arc::clone(&runner);
            let root = root.to_path_buf();
            async move {
                let spec = CommandSpec::new(Tool::Kustomize)
                    .arg("build")
                    .arg(display_directory(&directory))
                    .cwd(root.as_path())
                    .timeout(BUILD_TIMEOUT);
                let result = runner.run(spec).await;
                BuildOutcome {
                    index,
                    directory,
                    result,
                }
            }
        })
        .buffer_unordered(BUILD_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    let mut outcomes = outcomes;
    outcomes.sort_by_key(|outcome| outcome.index);

    let mut mappings = BTreeMap::new();
    for outcome in outcomes {
        let display = display_directory(&outcome.directory);
        match outcome.result {
            Ok(output) => {
                let filename = format!("kustomize-{:03}.yaml", outcome.index);
                let path = temporary.path().join(&filename);
                if let Err(error) = std::fs::write(&path, output.stdout.as_bytes()) {
                    report.add(
                        Finding::new(
                            STAGE,
                            format!("failed to write temporary render {filename}: {error}"),
                        )
                        .with_subject(format!("kustomization {display}"))
                        .with_path(kustomization_path(&outcome.directory)),
                    );
                } else {
                    mappings.insert(filename, display);
                }
            }
            Err(error) => {
                let message = describe_command_error(&error, "kustomize");
                report.add(
                    Finding::new(STAGE, format!("kustomize build failed:\n{message}"))
                        .with_subject(format!("kustomization {display}"))
                        .with_path(kustomization_path(&outcome.directory)),
                );
            }
        }
    }

    if !mappings.is_empty() {
        let spec = kubeconform_spec(temporary.path());
        if let Err(error) = runner.run(spec).await {
            let message = kubeconform_failure(&error, temporary.path(), &mappings);
            report.add(Finding::new(STAGE, message).with_subject("kubeconform"));
        }
    }
    report.sort_findings();
    report
}

fn display_directory(directory: &Path) -> String {
    if directory.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        directory.display().to_string()
    }
}

fn kustomization_path(directory: &Path) -> PathBuf {
    if directory.as_os_str().is_empty() {
        PathBuf::from("kustomization.yaml")
    } else {
        directory.join("kustomization.yaml")
    }
}

struct BuildOutcome {
    index: usize,
    directory: PathBuf,
    result: Result<CommandOutput, CommandError>,
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::ExitStatus;
    use std::sync::Arc;

    use astrarium_test_support::FakeCommandRunner;
    use astrarium_toolchain::command::CommandError;

    use super::{discover_kustomizations, run};
    use crate::check::StageFilters;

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

        let report = run(directory.path(), &StageFilters::default(), runner.clone()).await;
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
            ["-strict", "-ignore-missing-schemas", "-summary"]
        );
        assert!(kubeconform.timeout.is_some());
        let temporary = Path::new(&kubeconform.args[3]);
        assert!(!temporary.as_os_str().is_empty());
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
            "-summary",
            CommandError::Failed {
                command: "kubeconform".to_owned(),
                status: failure_status(),
                stdout: "kustomize-001.yaml - Service b is invalid\nSummary: 1 invalid\n"
                    .to_owned(),
                stderr: String::new(),
            },
        );

        let report = run(directory.path(), &StageFilters::default(), runner).await;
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
            "-summary",
            CommandError::Failed {
                command: "kubeconform".to_owned(),
                status: failure_status(),
                stdout: "kustomize-000.yaml - ConfigMap is invalid\n".to_owned(),
                stderr: String::new(),
            },
        );

        let report = run(directory.path(), &StageFilters::default(), runner.clone()).await;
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
                std::path::PathBuf::from("grafana"),
                std::path::PathBuf::from("monitoring"),
                std::path::PathBuf::from("monitoring/prometheus"),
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
                std::path::PathBuf::from("monitoring"),
                std::path::PathBuf::from("monitoring/prometheus"),
            ]
        );
    }
}
