//! Diagnostics file IO.

use std::fs;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};

use super::DiagnosticsError;
use super::report::DiagnosticsReport;

impl DiagnosticsReport {
    /// Writes `diagnostics.json` and `summary.md` into `directory`.
    ///
    /// The JSON report is redacted as well as the Markdown summary, so an
    /// artifact upload cannot leak Secrets. CI publication is deliberately a
    /// separate step ([`Self::emit_ci`]) so tests and library callers do not
    /// write fixture data into a real `$GITHUB_STEP_SUMMARY`.
    ///
    /// # Errors
    ///
    /// Returns [`DiagnosticsError`] when the directory or a file cannot be
    /// written.
    pub fn write(&self, directory: &Path) -> Result<PathBuf, DiagnosticsError> {
        fs::create_dir_all(directory).map_err(|source| DiagnosticsError::Directory {
            path: directory.to_path_buf(),
            source,
        })?;

        let json_path = directory.join("diagnostics.json");
        let json = serde_json::to_string_pretty(&self.redacted())?;
        fs::write(&json_path, json).map_err(|source| DiagnosticsError::Write {
            path: json_path.clone(),
            source,
        })?;

        let summary_path = directory.join("summary.md");
        fs::write(&summary_path, self.summary_markdown()).map_err(|source| {
            DiagnosticsError::Write {
                path: summary_path,
                source,
            }
        })?;

        Ok(json_path)
    }
}

/// Appends `contents` to `path`, creating the file when needed.
pub(super) fn append_to(path: &Path, contents: &str) -> Result<(), DiagnosticsError> {
    use std::io::Write as _;

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|source| DiagnosticsError::Write {
            path: path.to_path_buf(),
            source,
        })?;
    file.write_all(contents.as_bytes())
        .map_err(|source| DiagnosticsError::Write {
            path: path.to_path_buf(),
            source,
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use jiff::Timestamp;

    use crate::diagnostics::report::{AppDiagnostics, ArgoCdDiagnostics, ResourceDiagnostic};
    use crate::telemetry::RunResult;
    use astrarium_suite::AppName;

    use super::*;

    fn report() -> DiagnosticsReport {
        DiagnosticsReport {
            generated_at: Timestamp::now(),
            run_id: "run".to_owned(),
            summary: "alpha failed: token=abc".to_owned(),
            apps: vec![AppDiagnostics {
                app: Some(AppName::new("alpha").expect("app")),
                namespace: Some("alpha".to_owned()),
                phase: "wait".to_owned(),
                result: RunResult::Failure,
                message: Some("password=hunter2".to_owned()),
                resources: vec![ResourceDiagnostic {
                    api_version: "v1".to_owned(),
                    kind: "Secret".to_owned(),
                    namespace: Some("alpha".to_owned()),
                    name: "credentials".to_owned(),
                    message: "token=shhh".to_owned(),
                }],
                logs: BTreeMap::from([(
                    "alpha/alpha-pod/app".to_owned(),
                    "previous token=abcdef\n".to_owned(),
                )]),
                ..AppDiagnostics::default()
            }],
            argocd: ArgoCdDiagnostics {
                application_controller: vec!["token=abc failed to sync".to_owned()],
                repo_server: Vec::new(),
            },
        }
    }

    #[test]
    fn writes_redacted_json_and_summary() {
        let report = report();
        let directory = tempfile::tempdir().expect("tempdir");
        let json_path = report.write(directory.path()).expect("diagnostics written");
        let json = fs::read_to_string(&json_path).expect("json");
        let summary = fs::read_to_string(directory.path().join("summary.md")).expect("summary");

        for secret in ["hunter2", "abcdef", "shhh", "token=abc"] {
            assert!(!json.contains(secret), "JSON leaked {secret}");
            assert!(!summary.contains(secret), "summary leaked {secret}");
        }
        assert!(json.contains("\"kind\": \"Secret\""));
        assert!(json.contains("\"result\": \"failure\""));
        assert!(summary.contains("alpha"));
        assert!(summary.contains("Argo CD application controller"));
    }

    #[test]
    fn step_summary_appends_to_the_configured_file() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("summary.md");
        append_to(&path, "first\n").expect("appended");
        append_to(&path, "second\n").expect("appended");
        assert_eq!(
            fs::read_to_string(path).expect("summary"),
            "first\nsecond\n"
        );
    }
}
