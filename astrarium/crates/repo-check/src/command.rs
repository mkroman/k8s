//! Native tool commands, failure descriptions and output translation.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use astrarium_render::RenderError;
use astrarium_toolchain::command::{CommandError, CommandRunner, CommandSpec};
use futures::stream::{self, StreamExt};
use tokio::sync::Mutex;

use crate::report::{Finding, Report};
use crate::tools::ToolProbe;

/// Timeout for one `kubeconform` validation run.
const KUBECONFORM_TIMEOUT: Duration = Duration::from_secs(300);
/// Maximum number of rendered output files in one `kubeconform` invocation.
const KUBECONFORM_BATCH_FILES: usize = 8;
/// Maximum total size of rendered output files in one `kubeconform`
/// invocation.
const KUBECONFORM_BATCH_BYTES: u64 = 256 * 1024;
/// Maximum number of concurrent `kubeconform` batches.
const KUBECONFORM_CONCURRENCY: usize = 4;

/// Returns one finding for each missing required tool, deduplicated by name.
#[must_use]
pub(crate) fn preflight(
    probe: &dyn ToolProbe,
    stage: &'static str,
    programs: &[&str],
) -> Vec<Finding> {
    let mut seen = BTreeSet::new();
    let mut findings = Vec::new();
    for program in programs {
        if !seen.insert(*program) {
            continue;
        }
        if !probe.is_available(program) {
            findings.push(
                Finding::new(
                    stage,
                    format!("required tool `{program}` is not installed or not on PATH"),
                )
                .with_subject(*program),
            );
        }
    }
    findings
}

/// Builds a command that targets a native tool without a [`Tool`] enum value.
///
/// [`Tool`]: astrarium_toolchain::command::Tool
#[must_use]
pub(crate) fn native_spec(program: &str, timeout: Duration) -> CommandSpec {
    let mut spec = CommandSpec::default();
    program.clone_into(&mut spec.program);
    spec.timeout = Some(timeout);
    spec
}

/// Shared `kubeconform` schema cache with serialized command execution.
///
/// `kubeconform` writes downloaded schemas non-atomically, so concurrent
/// invocations sharing one cache directory can observe a partially written
/// schema file. The mutex serializes invocations across batches and across the
/// Kustomize and Helm stages while retaining a single shared schema cache.
#[derive(Debug)]
pub(crate) struct KubeconformCache {
    directory: PathBuf,
    lock: Mutex<()>,
}

impl KubeconformCache {
    /// Creates a cache wrapper for `directory`.
    #[must_use]
    pub(crate) fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            lock: Mutex::new(()),
        }
    }

    /// Returns the schema cache directory passed to `kubeconform`.
    #[must_use]
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }
}

/// Builds one batched `kubeconform` validation command for rendered files.
///
/// The command runs with `directory` as its working directory and shares
/// `cache` with other `kubeconform` invocations so schemas are not downloaded
/// repeatedly. `-summary` is intentionally omitted so each failed batch keeps
/// its diagnostics within the toolchain's bounded error output.
#[must_use]
pub(crate) fn kubeconform_spec(directory: &Path, cache: &Path, files: &[String]) -> CommandSpec {
    let mut spec = native_spec("kubeconform", KUBECONFORM_TIMEOUT);
    spec.args = vec![
        "-strict".to_owned(),
        "-ignore-missing-schemas".to_owned(),
        "-cache".to_owned(),
        cache.display().to_string(),
    ];
    spec.args.extend(files.iter().cloned());
    spec.cwd = Some(directory.to_path_buf());
    spec
}

/// Splits rendered files into deterministic batches bounded by file count and
/// total size.
fn kubeconform_batches(directory: &Path, mappings: &BTreeMap<String, String>) -> Vec<Vec<String>> {
    let mut batches = Vec::new();
    let mut current = Vec::new();
    let mut current_bytes = 0_u64;
    for filename in mappings.keys() {
        let size = std::fs::metadata(directory.join(filename)).map_or(0, |metadata| metadata.len());
        if !current.is_empty()
            && (current.len() >= KUBECONFORM_BATCH_FILES
                || current_bytes.saturating_add(size) > KUBECONFORM_BATCH_BYTES)
        {
            batches.push(std::mem::take(&mut current));
            current_bytes = 0;
        }
        current.push(filename.clone());
        current_bytes = current_bytes.saturating_add(size);
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

/// Validates rendered output files in bounded batches, collecting every
/// batch's failure with temporary filenames translated to subjects.
pub(crate) async fn run_kubeconform_batches(
    runner: &dyn CommandRunner,
    stage: &'static str,
    directory: &Path,
    mappings: &BTreeMap<String, String>,
    cache: &KubeconformCache,
    report: &mut Report,
) {
    if mappings.is_empty() {
        return;
    }
    let batches = kubeconform_batches(directory, mappings);
    let outcomes = stream::iter(batches.into_iter().enumerate())
        .map(|(index, files)| async move {
            let spec = kubeconform_spec(directory, cache.directory(), &files);
            let _guard = cache.lock.lock().await;
            let result = runner.run(spec).await;
            (index, result)
        })
        .buffer_unordered(KUBECONFORM_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    let mut outcomes = outcomes;
    outcomes.sort_by_key(|(index, _)| *index);
    for (_, result) in outcomes {
        if let Err(error) = result {
            let message = kubeconform_failure(&error, directory, mappings);
            report.add(Finding::new(stage, message).with_subject("kubeconform"));
        }
    }
}

/// Returns whether a command failed because its executable was not found.
#[must_use]
pub(crate) fn is_missing_program(error: &CommandError) -> bool {
    match error {
        CommandError::Spawn { source, .. } => matches!(source.kind(), ErrorKind::NotFound),
        CommandError::Timeout { .. } | CommandError::Failed { .. } => false,
    }
}

/// Formats a failed external command including captured stdout and stderr.
#[must_use]
pub(crate) fn describe_command_error(error: &CommandError, program: &str) -> String {
    if is_missing_program(error) {
        return format!("`{program}` is not installed or not on PATH");
    }
    match error {
        CommandError::Failed {
            command,
            status,
            stdout,
            stderr,
        } => {
            let mut message = format!("command failed with {status}: {command}");
            append_output(&mut message, "stdout", stdout);
            append_output(&mut message, "stderr", stderr);
            message
        }
        CommandError::Spawn { .. } | CommandError::Timeout { .. } => error.to_string(),
    }
}

/// Formats a render error, expanding Helm command failures to include output.
#[must_use]
pub(crate) fn describe_render_error(error: &RenderError) -> String {
    match error {
        RenderError::Command(command) => describe_command_error(command, "helm"),
        other => other.to_string(),
    }
}

/// Formats a failed `kubeconform` run with temporary names translated.
#[must_use]
pub(crate) fn kubeconform_failure(
    error: &CommandError,
    directory: &Path,
    mappings: &BTreeMap<String, String>,
) -> String {
    if is_missing_program(error) {
        return "`kubeconform` is not installed or not on PATH".to_owned();
    }
    match error {
        CommandError::Failed {
            command,
            status,
            stdout,
            stderr,
        } => {
            let combined = [stdout.trim(), stderr.trim()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            let translated = translate_output(&combined, directory, mappings);
            if translated.is_empty() {
                format!("kubeconform failed with {status}: {command}")
            } else {
                format!("kubeconform failed with {status}:\n{translated}")
            }
        }
        CommandError::Spawn { .. } | CommandError::Timeout { .. } => error.to_string(),
    }
}

/// Replaces temporary render paths in tool output with their subject labels.
#[must_use]
pub(crate) fn translate_output(
    output: &str,
    directory: &Path,
    mappings: &BTreeMap<String, String>,
) -> String {
    let mut replacements = Vec::with_capacity(mappings.len() * 2);
    for (filename, subject) in mappings {
        let full_path = directory.join(filename).display().to_string();
        replacements.push((full_path, subject.clone()));
        replacements.push((filename.clone(), subject.clone()));
    }
    replacements.sort_by_key(|left| Reverse(left.0.len()));
    let mut translated = output.to_owned();
    for (needle, replacement) in replacements {
        translated = translated.replace(&needle, &replacement);
    }
    translated
}

fn append_output(message: &mut String, label: &str, output: &str) {
    let trimmed = output.trim();
    if !trimmed.is_empty() {
        let _ = write!(message, "\n{label}:\n{trimmed}");
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::future::Future;
    use std::io;
    use std::path::Path;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use astrarium_test_support::FakeCommandRunner;
    use astrarium_toolchain::command::{CommandError, CommandOutput, CommandRunner, CommandSpec};

    use super::{
        KubeconformCache, is_missing_program, kubeconform_batches, kubeconform_failure,
        kubeconform_spec, native_spec, preflight, run_kubeconform_batches, translate_output,
    };
    use crate::report::Report;
    use crate::tools::MissingTools;

    #[test]
    fn preflight_reports_each_missing_tool_once() {
        let probe = MissingTools::missing(&["helm", "kubeconform"]);
        let findings = preflight(
            &probe,
            "helm",
            &["helm", "kubeconform", "helm", "kustomize"],
        );
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].subject.as_deref(), Some("helm"));
        assert_eq!(findings[1].subject.as_deref(), Some("kubeconform"));
        assert!(findings[0].message.contains("not installed or not on PATH"));
    }

    #[test]
    fn kubeconform_missing_program_has_a_clear_message() {
        let error = CommandError::Spawn {
            command: "kubeconform".to_owned(),
            source: io::Error::new(io::ErrorKind::NotFound, "missing"),
        };
        let message = kubeconform_failure(&error, Path::new("/tmp/rendered"), &BTreeMap::new());
        assert_eq!(message, "`kubeconform` is not installed or not on PATH");
    }

    #[test]
    fn native_spec_has_no_tool_and_sets_timeout() {
        let spec = native_spec("yamllint", std::time::Duration::from_secs(5));
        assert_eq!(spec.tool(), None);
        assert_eq!(spec.program, "yamllint");
        assert_eq!(spec.timeout, Some(std::time::Duration::from_secs(5)));
    }

    #[test]
    fn missing_program_is_detected() {
        let missing = CommandError::Spawn {
            command: "kubeconform".to_owned(),
            source: io::Error::new(io::ErrorKind::NotFound, "missing"),
        };
        assert!(is_missing_program(&missing));
        let denied = CommandError::Spawn {
            command: "kubeconform".to_owned(),
            source: io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
        };
        assert!(!is_missing_program(&denied));
    }

    #[test]
    fn translates_full_temp_paths_and_filenames() {
        let directory = Path::new("/tmp/rendered");
        let mappings = BTreeMap::from([
            ("001-b.yaml".to_owned(), "app b (prod)".to_owned()),
            ("000-a.yaml".to_owned(), "app a (prod)".to_owned()),
        ]);
        let output =
            "/tmp/rendered/000-a.yaml - ConfigMap a is invalid\n001-b.yaml - Service b is invalid";
        let translated = translate_output(output, directory, &mappings);
        assert_eq!(
            translated,
            "app a (prod) - ConfigMap a is invalid\napp b (prod) - Service b is invalid"
        );
    }

    #[test]
    fn kubeconform_spec_uses_cache_working_directory_and_no_summary() {
        let spec = kubeconform_spec(
            Path::new("/tmp/rendered"),
            Path::new("/tmp/cache"),
            &["000-a.yaml".to_owned()],
        );
        assert_eq!(
            spec.args,
            [
                "-strict",
                "-ignore-missing-schemas",
                "-cache",
                "/tmp/cache",
                "000-a.yaml"
            ]
        );
        assert_eq!(spec.cwd.as_deref(), Some(Path::new("/tmp/rendered")));
        assert!(spec.timeout.is_some());
    }

    #[test]
    fn kubeconform_batches_bound_file_count_and_size() {
        let directory = tempfile::tempdir().expect("tempdir");
        let mut mappings = BTreeMap::new();
        for index in 0..10 {
            let filename = format!("{index:03}.yaml");
            std::fs::write(directory.path().join(&filename), "apiVersion: v1\n")
                .expect("rendered file");
            mappings.insert(filename, format!("subject {index}"));
        }
        let batches = kubeconform_batches(directory.path(), &mappings);
        assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), vec![8, 2]);
        assert_eq!(batches[0][0], "000.yaml");
        assert_eq!(batches[1][1], "009.yaml");

        std::fs::write(directory.path().join("000.yaml"), "x".repeat(300 * 1024))
            .expect("large file");
        let batches = kubeconform_batches(directory.path(), &mappings);
        assert_eq!(batches[0], vec!["000.yaml"]);
    }

    fn failure_status() -> std::process::ExitStatus {
        std::process::Command::new("sh")
            .args(["-c", "exit 1"])
            .status()
            .expect("failure status")
    }

    #[tokio::test]
    async fn kubeconform_batch_failures_report_all_subjects() {
        let directory = tempfile::tempdir().expect("tempdir");
        let cache = tempfile::tempdir().expect("cache");
        let runner = Arc::new(FakeCommandRunner::new());
        let mut mappings = BTreeMap::new();
        for index in 0..10 {
            let filename = format!("{index:03}.yaml");
            std::fs::write(directory.path().join(&filename), "apiVersion: v1\n")
                .expect("rendered file");
            mappings.insert(filename, format!("app {index}"));
        }
        // Match each batch by a filename unique to it; all batches run with
        // the shared cache and report their own invalid files.
        runner.push_error_for(
            "000.yaml",
            CommandError::Failed {
                command: "kubeconform".to_owned(),
                status: failure_status(),
                stdout: "000.yaml - ConfigMap a is invalid\n".to_owned(),
                stderr: String::new(),
            },
        );
        runner.push_error_for(
            "008.yaml",
            CommandError::Failed {
                command: "kubeconform".to_owned(),
                status: failure_status(),
                stdout: "009.yaml - Service j is invalid\n".to_owned(),
                stderr: String::new(),
            },
        );
        let mut report = Report::new();
        let cache = KubeconformCache::new(cache.path());
        run_kubeconform_batches(
            runner.as_ref(),
            "helm",
            directory.path(),
            &mappings,
            &cache,
            &mut report,
        )
        .await;
        assert_eq!(report.checks, 0);
        assert_eq!(report.findings.len(), 2, "{:?}", report.findings);
        let messages: Vec<&str> = report
            .findings
            .iter()
            .map(|finding| finding.message.as_str())
            .collect();
        assert!(
            messages
                .iter()
                .any(|message| message.contains("app 0 - ConfigMap a is invalid"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("app 9 - Service j is invalid"))
        );
        assert!(
            !report
                .findings
                .iter()
                .any(|finding| finding.message.contains(".yaml"))
        );
        let calls = runner.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|call| {
            call.args.iter().any(|arg| arg == "-cache")
                && call
                    .args
                    .iter()
                    .any(|arg| arg == &cache.directory().display().to_string())
                && !call.args.iter().any(|arg| arg == "-summary")
        }));
        let mut names: Vec<String> = calls
            .iter()
            .flat_map(|call| {
                call.args
                    .iter()
                    .filter(|arg| {
                        Path::new(arg)
                            .extension()
                            .is_some_and(|extension| extension.eq_ignore_ascii_case("yaml"))
                    })
                    .cloned()
            })
            .collect();
        names.sort();
        assert_eq!(names.len(), 10);
    }

    #[derive(Debug, Default)]
    struct SerializationProbe {
        active: AtomicUsize,
        max_active: AtomicUsize,
    }

    impl CommandRunner for SerializationProbe {
        fn run<'life0, 'async_trait>(
            &'life0 self,
            _spec: CommandSpec,
        ) -> Pin<Box<dyn Future<Output = Result<CommandOutput, CommandError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_active.fetch_max(active, Ordering::SeqCst);
                tokio::task::yield_now().await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                Ok(CommandOutput {
                    status: std::process::ExitStatus::default(),
                    stdout: String::new(),
                    stderr: String::new(),
                })
            })
        }
    }

    #[tokio::test]
    async fn kubeconform_cache_serializes_concurrent_batches() {
        let directory = tempfile::tempdir().expect("directory");
        std::fs::write(directory.path().join("000.yaml"), "apiVersion: v1\n")
            .expect("rendered file");
        let mappings = BTreeMap::from([("000.yaml".to_owned(), "app demo".to_owned())]);
        let cache = Arc::new(KubeconformCache::new("cache"));
        let probe = Arc::new(SerializationProbe::default());
        let mut first = Report::new();
        let mut second = Report::new();
        tokio::join!(
            run_kubeconform_batches(
                probe.as_ref(),
                "helm",
                directory.path(),
                &mappings,
                &cache,
                &mut first,
            ),
            run_kubeconform_batches(
                probe.as_ref(),
                "helm",
                directory.path(),
                &mappings,
                &cache,
                &mut second,
            ),
        );
        assert_eq!(probe.max_active.load(Ordering::SeqCst), 1);
        assert_eq!(probe.active.load(Ordering::SeqCst), 0);
        assert!(first.findings.is_empty(), "{first}");
        assert!(second.findings.is_empty(), "{second}");
    }
}
