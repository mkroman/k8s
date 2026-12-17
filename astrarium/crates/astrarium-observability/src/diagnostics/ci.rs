//! GitHub Actions output for diagnostics.

use std::ffi::OsString;
use std::path::Path;

use astrarium_toolchain::redact;

use super::DiagnosticsError;
use super::report::DiagnosticsReport;
use super::write;
use crate::telemetry::RunResult;
use astrarium_suite::AppName;

impl DiagnosticsReport {
    /// Appends the Markdown summary to `$GITHUB_STEP_SUMMARY` when set.
    ///
    /// Returns `Ok(false)` outside GitHub Actions. A write failure is returned
    /// so the caller can warn without changing a run's result.
    ///
    /// # Errors
    ///
    /// Returns [`DiagnosticsError::Write`] when the summary file cannot be
    /// appended to.
    pub fn append_github_step_summary(&self) -> Result<bool, DiagnosticsError> {
        let Some(path) = github_env("GITHUB_STEP_SUMMARY") else {
            return Ok(false);
        };
        if path.is_empty() {
            return Ok(false);
        }
        write::append_to(Path::new(&path), &self.summary_markdown())?;
        Ok(true)
    }

    /// Returns `::error` annotations for failed apps.
    ///
    /// The strings are escaped for GitHub Actions commands and redacted.
    #[must_use]
    pub fn github_annotations(&self) -> Vec<String> {
        self.apps
            .iter()
            .filter(|app| !matches!(app.result, RunResult::Success | RunResult::Skip))
            .map(|app| {
                let name = app.app.as_ref().map_or("<unknown>", AppName::as_str);
                let message = app
                    .message
                    .clone()
                    .unwrap_or_else(|| format!("{} failed in phase {}", name, app.phase));
                format!(
                    "::error title={}::{}",
                    escape_github_property(&format!("Astrarium app {name}")),
                    escape_github_data(&redact::text(&message))
                )
            })
            .collect()
    }

    /// Appends the CI summary and emits annotations inside GitHub Actions.
    ///
    /// # Errors
    ///
    /// Returns [`DiagnosticsError::Write`] when the step summary cannot be
    /// appended to.
    pub fn emit_ci(&self) -> Result<(), DiagnosticsError> {
        self.append_github_step_summary()?;
        if std::env::var_os("GITHUB_ACTIONS").is_some() {
            for annotation in self.github_annotations() {
                eprintln!("{annotation}");
            }
        }
        Ok(())
    }
}

/// Returns a non-empty GitHub Actions environment variable.
fn github_env(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

/// Escapes a GitHub Actions command's message payload.
fn escape_github_data(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '%' => escaped.push_str("%25"),
            '\r' => escaped.push_str("%0D"),
            '\n' => escaped.push_str("%0A"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// Escapes a GitHub Actions command's property value.
///
/// Property values additionally escape `:` and `,`, which separate the
/// command's properties.
fn escape_github_property(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in escape_github_data(value).chars() {
        match character {
            ':' => escaped.push_str("%3A"),
            ',' => escaped.push_str("%2C"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::*;
    use crate::diagnostics::report::{AppDiagnostics, ArgoCdDiagnostics};

    fn report() -> DiagnosticsReport {
        DiagnosticsReport {
            generated_at: Timestamp::now(),
            run_id: "run".to_owned(),
            summary: "token=abc".to_owned(),
            apps: vec![AppDiagnostics {
                app: Some(AppName::new("alpha").expect("app")),
                phase: "wait".to_owned(),
                result: RunResult::Failure,
                message: Some("password=hunter2".to_owned()),
                ..AppDiagnostics::default()
            }],
            argocd: ArgoCdDiagnostics::default(),
        }
    }

    #[test]
    fn github_annotations_are_escaped_and_redacted() {
        let annotations = report().github_annotations();
        assert_eq!(annotations.len(), 1);
        assert!(annotations[0].starts_with("::error title=Astrarium app alpha::"));
        assert!(!annotations[0].contains("hunter2"));
        assert!(!annotations[0].contains('\n'));

        assert_eq!(escape_github_data("a%b\r\nc"), "a%25b%0D%0Ac");
    }

    #[test]
    fn github_annotation_properties_escape_colons_and_commas() {
        assert_eq!(
            escape_github_property("app: alpha,beta%"),
            "app%3A alpha%2Cbeta%25"
        );
    }

    #[test]
    fn successful_and_skipped_apps_have_no_annotations() {
        let mut report = report();
        report.apps[0].result = RunResult::Success;
        assert_eq!(report.github_annotations().len(), 0);
        report.apps[0].result = RunResult::Skip;
        assert_eq!(report.github_annotations().len(), 0);
        report.apps[0].result = RunResult::Timeout;
        assert_eq!(report.github_annotations().len(), 1);
    }
}
