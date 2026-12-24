//! Native tool commands, failure descriptions and output translation.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use astrarium_render::RenderError;
use astrarium_toolchain::command::{CommandError, CommandSpec};

use crate::report::Finding;
use crate::tools::ToolProbe;

/// Timeout for one `kubeconform` validation run.
const KUBECONFORM_TIMEOUT: Duration = Duration::from_secs(300);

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

/// Builds the shared `kubeconform` validation command for a directory.
#[must_use]
pub(crate) fn kubeconform_spec(directory: &Path) -> CommandSpec {
    let mut spec = native_spec("kubeconform", KUBECONFORM_TIMEOUT);
    spec.args = vec![
        "-strict".to_owned(),
        "-ignore-missing-schemas".to_owned(),
        "-summary".to_owned(),
        directory.display().to_string(),
    ];
    spec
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
    use std::io;
    use std::path::Path;

    use astrarium_toolchain::command::CommandError;

    use super::{
        is_missing_program, kubeconform_failure, native_spec, preflight, translate_output,
    };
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
}
