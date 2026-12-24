//! Kustomize build and `kubeconform` validation stage.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use astrarium_toolchain::command::{CommandError, CommandOutput, CommandRunner, CommandSpec, Tool};
use futures::stream::{self, StreamExt};
use tempfile::Builder;

use crate::check::StageFilters;
use crate::command::{describe_command_error, kubeconform_failure, kubeconform_spec, preflight};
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

/// Runs the Kustomize build and `kubeconform` stage against `root`.
pub async fn run(
    root: &Path,
    filters: &StageFilters,
    runner: Arc<dyn CommandRunner>,
    probe: &dyn ToolProbe,
) -> Report {
    let mut report = Report::default();
    let kustomizations = match discover_kustomizations(root, filters) {
        Ok(kustomizations) => kustomizations,
        Err(error) => {
            report.checks = 1;
            report.add(Finding::new(STAGE, error.to_string()));
            return report;
        }
    };
    if kustomizations.is_empty() {
        return report;
    }
    let missing = preflight(probe, STAGE, &["kustomize", "kubeconform"]);
    if !missing.is_empty() {
        for finding in missing {
            report.add(finding);
        }
        return report;
    }
    let temporary = match Builder::new().prefix("repo-check-kustomize-").tempdir() {
        Ok(temporary) => temporary,
        Err(error) => {
            report.checks = 1;
            report.add(Finding::new(
                STAGE,
                format!("failed to create temporary directory: {error}"),
            ));
            return report;
        }
    };
    report.checks = kustomizations.len();

    let outcomes = stream::iter(kustomizations.into_iter().enumerate())
        .map(|(index, kustomization)| {
            let runner = Arc::clone(&runner);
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

    let mut mappings = BTreeMap::new();
    for outcome in outcomes {
        let display = display_directory(&outcome.kustomization.directory);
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
                        .with_path(outcome.kustomization.file),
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
                        .with_path(outcome.kustomization.file),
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

    use super::{Kustomization, discover_kustomizations, run};
    use crate::check::StageFilters;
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
            "-summary",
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
}
