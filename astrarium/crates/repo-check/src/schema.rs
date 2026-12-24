//! `apps/values.schema.json` generation and freshness checks.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

/// The repository-relative path of the generated values schema.
pub const SCHEMA_PATH: &str = "apps/values.schema.json";

/// The action for the `schema apps-values` command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaAction {
    /// Print the schema to stdout.
    Print,
    /// Write the schema to `apps/values.schema.json`.
    Write,
    /// Compare the committed schema with the generated schema.
    Check,
}

/// The result of running a schema command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaResult {
    /// The process exit code.
    pub exit_code: u8,
    /// Text to print to stdout.
    pub stdout: String,
    /// Text to print to stderr.
    pub stderr: String,
}

/// Errors while generating or writing the schema.
#[derive(Debug, Error)]
pub enum SchemaError {
    /// The schema could not be serialized.
    #[error("failed to serialize apps/values.yaml schema: {0}")]
    Json(#[from] serde_json::Error),
    /// The schema file could not be written.
    #[error("failed to write {path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
}

/// Renders the pretty-printed JSON schema with a trailing newline.
///
/// # Errors
///
/// Returns [`SchemaError::Json`] when the schema cannot be serialized.
pub fn rendered_schema() -> Result<String, SchemaError> {
    let schema = astrarium_suite::values_catalog_schema();
    let mut rendered = serde_json::to_string_pretty(&schema)?;
    rendered.push('\n');
    Ok(rendered)
}

/// Runs a schema action against the repository at `root`.
///
/// # Errors
///
/// Returns [`SchemaError`] when the schema cannot be serialized or written.
pub fn run(root: &Path, action: SchemaAction) -> Result<SchemaResult, SchemaError> {
    let rendered = rendered_schema()?;
    match action {
        SchemaAction::Print => Ok(SchemaResult {
            exit_code: 0,
            stdout: rendered,
            stderr: String::new(),
        }),
        SchemaAction::Write => {
            let path = root.join(SCHEMA_PATH);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|source| SchemaError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            std::fs::write(&path, &rendered).map_err(|source| SchemaError::Io {
                path: path.clone(),
                source,
            })?;
            Ok(SchemaResult {
                exit_code: 0,
                stdout: format!("Wrote {SCHEMA_PATH} ({} bytes).\n", rendered.len()),
                stderr: String::new(),
            })
        }
        SchemaAction::Check => {
            let path = root.join(SCHEMA_PATH);
            match std::fs::read_to_string(&path) {
                Ok(actual) if actual == rendered => Ok(SchemaResult {
                    exit_code: 0,
                    stdout: format!("{SCHEMA_PATH} is up to date.\n"),
                    stderr: String::new(),
                }),
                Ok(actual) => Ok(SchemaResult {
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: format!("{}\n", diff_summary(&rendered, &actual)),
                }),
                Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(SchemaResult {
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: format!(
                        "{SCHEMA_PATH} is missing; run `repo-check schema apps-values --write` to generate it\n"
                    ),
                }),
                Err(source) => Err(SchemaError::Io { path, source }),
            }
        }
    }
}

fn diff_summary(expected: &str, actual: &str) -> String {
    let expected_lines = expected.lines().collect::<Vec<_>>();
    let actual_lines = actual.lines().collect::<Vec<_>>();
    let first_different = expected_lines
        .iter()
        .zip(actual_lines.iter())
        .position(|(expected_line, actual_line)| expected_line != actual_line)
        .or_else(|| {
            (expected_lines.len() != actual_lines.len())
                .then(|| expected_lines.len().min(actual_lines.len()))
        });
    let mut summary = format!(
        "{SCHEMA_PATH} is stale: expected {} line(s) ({} bytes), found {} line(s) ({} bytes)",
        expected_lines.len(),
        expected.len(),
        actual_lines.len(),
        actual.len()
    );
    if let Some(index) = first_different {
        let expected_line = expected_lines
            .get(index)
            .copied()
            .unwrap_or("<end of file>");
        let actual_line = actual_lines.get(index).copied().unwrap_or("<end of file>");
        let _ = write!(
            summary,
            "\nfirst difference at line {}:\n  expected: {expected_line}\n  found: {actual_line}",
            index + 1
        );
    }
    summary.push_str("\nrun `repo-check schema apps-values --write` to regenerate it");
    summary
}

#[cfg(test)]
mod tests {
    use super::{SCHEMA_PATH, SchemaAction, rendered_schema, run};

    #[test]
    fn rendered_schema_is_pretty_json_with_trailing_newline() {
        let rendered = rendered_schema().expect("rendered schema");
        assert!(rendered.ends_with('\n'));
        let parsed: serde_json::Value = serde_json::from_str(&rendered).expect("valid JSON");
        assert_eq!(parsed, astrarium_suite::values_catalog_schema());
    }

    #[test]
    fn writes_prints_and_checks_the_schema() {
        let directory = tempfile::tempdir().expect("tempdir");
        let printed = run(directory.path(), SchemaAction::Print).expect("print");
        assert_eq!(printed.exit_code, 0);
        assert!(printed.stdout.starts_with("{\n"));

        let written = run(directory.path(), SchemaAction::Write).expect("write");
        assert_eq!(written.exit_code, 0);
        assert!(written.stdout.contains(SCHEMA_PATH));
        let path = directory.path().join(SCHEMA_PATH);
        assert_eq!(
            std::fs::read_to_string(&path).expect("written schema"),
            printed.stdout
        );

        let checked = run(directory.path(), SchemaAction::Check).expect("check");
        assert_eq!(checked.exit_code, 0);
        assert!(checked.stdout.contains("up to date"));

        std::fs::write(&path, "{\n  \"stale\": true\n}\n").expect("stale schema");
        let stale = run(directory.path(), SchemaAction::Check).expect("stale check");
        assert_eq!(stale.exit_code, 1);
        assert!(stale.stderr.contains("stale"));
        assert!(stale.stderr.contains("first difference at line 2"));
        assert!(stale.stderr.contains("--write"));
    }

    #[test]
    fn check_reports_a_missing_schema() {
        let directory = tempfile::tempdir().expect("tempdir");
        let checked = run(directory.path(), SchemaAction::Check).expect("missing check");
        assert_eq!(checked.exit_code, 1);
        assert!(checked.stderr.contains("missing"));
    }
}
