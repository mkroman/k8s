//! Plan output rendering for terminals, JSON consumers and GitHub Actions.

use std::error::Error;
use std::fmt;
use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Error as JsonError;
use serde_json::Value;

use astrarium_suite::plan::{Plan, PlannedApp, SelectionReason};

const fn is_matrix_target(app: &PlannedApp) -> bool {
    !matches!(app.reason, SelectionReason::DependencyOf(_))
}

/// Returns true when the plan has at least one app that runs as a matrix job.
fn has_matrix_targets(plan: &Plan) -> bool {
    plan.apps.iter().any(is_matrix_target)
}

/// Renders the GitHub Actions matrix.
///
/// Dependency-only entries are omitted: the job for the app that requires them
/// deploys those prerequisites itself. The full dependency-ordered plan stays
/// in the JSON `apps` array and the summary.
#[must_use]
pub(super) fn matrix(plan: &Plan) -> Value {
    let include: Vec<Value> = plan
        .apps
        .iter()
        .filter(|app| is_matrix_target(app))
        .map(|app| serde_json::json!({"app": app.name.as_str()}))
        .collect();
    serde_json::json!({ "include": include })
}

/// Renders the plan and its matrix as JSON.
///
/// # Errors
///
/// Returns an error if the plan cannot be serialized.
pub(super) fn to_json(plan: &Plan) -> Result<Value, JsonError> {
    let mut value = serde_json::to_value(plan)?;
    value["matrix"] = matrix(plan);
    value["has_apps"] = Value::Bool(has_matrix_targets(plan));
    Ok(value)
}

/// Renders the plan as a human-readable summary.
#[must_use]
pub(super) fn summary(plan: &Plan) -> String {
    let mut output = String::new();
    output.push_str("Astrarium plan\n");
    match &plan.base {
        Some(base) => {
            let _ = writeln!(output, "  base: {base}");
        }
        None => output.push_str("  base: (empty tree)\n"),
    }
    let _ = writeln!(output, "  head: {}", plan.head);
    if plan.apps.is_empty() {
        output.push_str("  apps: none\n");
        return output;
    }
    let _ = writeln!(output, "  apps: {} (in dependency order)", plan.apps.len());
    for app in &plan.apps {
        let _ = writeln!(
            output,
            "    {} (wave {}, {})",
            app.name, app.wave, app.reason
        );
    }
    output
}

/// Renders the GitHub Actions outputs (`matrix` and `has_apps`).
#[must_use]
pub(super) fn github_output(plan: &Plan) -> String {
    let matrix =
        serde_json::to_string(&matrix(plan)).unwrap_or_else(|_| r#"{"include":[]}"#.to_owned());
    format!("matrix={matrix}\nhas_apps={}\n", has_matrix_targets(plan))
}

/// Renders a GitHub Actions step summary in Markdown.
#[must_use]
pub(super) fn step_summary(plan: &Plan) -> String {
    let mut output = String::new();
    output.push_str("## Astrarium plan\n\n");
    match &plan.base {
        Some(base) => {
            let _ = writeln!(output, "- Base: `{base}`");
        }
        None => output.push_str("- Base: empty tree\n"),
    }
    let _ = writeln!(output, "- Head: `{}`", plan.head);

    if plan.apps.is_empty() {
        output.push_str("\nNo apps selected.\n");
        return output;
    }

    let _ = writeln!(output, "\n{} app(s) selected:\n", plan.apps.len());
    output.push_str("| App | Wave | Reason |\n");
    output.push_str("| --- | ---: | --- |\n");
    for app in &plan.apps {
        let reason = app
            .reason
            .to_string()
            .replace('|', "\\|")
            .replace('\n', " ");
        let _ = writeln!(output, "| {} | {} | {} |", app.name, app.wave, reason);
    }
    output
}

/// Writes `matrix` and `has_apps` to a GitHub Actions output file, appending
/// when the file already exists.
///
/// # Errors
///
/// Returns [`OutputError`] when the file cannot be written.
pub(super) fn write_github_output(plan: &Plan, path: impl AsRef<Path>) -> Result<(), OutputError> {
    append_output(path.as_ref(), &github_output(plan), "GitHub output")
}

/// Appends a Markdown plan summary to a GitHub Actions step summary file.
///
/// # Errors
///
/// Returns [`OutputError`] when the file cannot be written.
pub(super) fn append_step_summary(plan: &Plan, path: impl AsRef<Path>) -> Result<(), OutputError> {
    let summary = format!("\n{}\n", step_summary(plan));
    append_output(path.as_ref(), &summary, "GitHub step summary")
}

fn append_output(path: &Path, contents: &str, what: &'static str) -> Result<(), OutputError> {
    use std::io::Write as _;

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|source| OutputError {
            what,
            path: path.to_path_buf(),
            source,
        })?;
    file.write_all(contents.as_bytes())
        .map_err(|source| OutputError {
            what,
            path: path.to_path_buf(),
            source,
        })
}

/// An error appending plan output to a GitHub Actions file.
#[derive(Debug)]
pub(super) struct OutputError {
    what: &'static str,
    path: PathBuf,
    source: io::Error,
}

impl fmt::Display for OutputError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "failed to write {} {}: {}",
            self.what,
            self.path.display(),
            self.source
        )
    }
}

impl Error for OutputError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

#[cfg(test)]
mod tests {
    use astrarium_suite::AppName;
    use astrarium_suite::Revision;
    use astrarium_suite::plan::{Plan, PlannedApp, SelectionReason};

    use std::path::PathBuf;

    fn sample_plan(apps: Vec<PlannedApp>) -> Plan {
        Plan {
            base: None,
            head: Revision::new("abc").expect("valid revision"),
            apps,
        }
    }

    fn sample_app(name: &str, reason: SelectionReason) -> PlannedApp {
        PlannedApp {
            name: AppName::new(name).expect("valid app name"),
            reason,
            wave: 0,
            requires: Vec::new(),
        }
    }

    #[test]
    fn matrix_shape_is_stable() {
        let plan = sample_plan(vec![sample_app("alpha", SelectionReason::All)]);
        assert_eq!(
            super::matrix(&plan),
            serde_json::json!({"include": [{"app": "alpha"}]})
        );
    }

    #[test]
    fn empty_matrix_is_empty_include() {
        let plan = sample_plan(Vec::new());
        assert_eq!(super::matrix(&plan), serde_json::json!({"include": []}));
        assert!(!plan.has_apps());
        assert!(!super::has_matrix_targets(&plan));
        assert!(super::github_output(&plan).contains("has_apps=false"));
        assert!(super::github_output(&plan).contains(r#"matrix={"include":[]}"#));
        assert_eq!(
            super::to_json(&plan).expect("serialize plan JSON")["has_apps"],
            serde_json::json!(false)
        );
        assert!(super::step_summary(&plan).contains("No apps selected."));
    }

    #[test]
    fn dependency_only_apps_are_excluded_from_the_matrix() {
        let plan = sample_plan(vec![
            sample_app(
                "dependency",
                SelectionReason::DependencyOf(AppName::new("changed").expect("valid app name")),
            ),
            sample_app(
                "changed",
                SelectionReason::Changed(vec![PathBuf::from("changed/Chart.yaml")]),
            ),
            sample_app("explicit", SelectionReason::Explicit),
        ]);
        assert_eq!(
            super::matrix(&plan),
            serde_json::json!({"include": [{"app": "changed"}, {"app": "explicit"}]})
        );
        assert!(super::has_matrix_targets(&plan));

        let value = super::to_json(&plan).expect("serialize plan JSON");
        assert_eq!(value["has_apps"], serde_json::json!(true));
        assert_eq!(
            value["matrix"],
            serde_json::json!({"include": [{"app": "changed"}, {"app": "explicit"}]})
        );
        assert_eq!(value["apps"].as_array().map(Vec::len), Some(3));
        assert_eq!(value["apps"][0]["name"], "dependency");
        assert_eq!(value["apps"][0]["reason"]["kind"], "dependency_of");
        assert_eq!(value["apps"][1]["name"], "changed");
        assert_eq!(value["apps"][2]["name"], "explicit");

        let output = super::github_output(&plan);
        assert!(output.contains(r#"matrix={"include":[{"app":"changed"},{"app":"explicit"}]}"#));
        assert!(output.contains("has_apps=true"));
        let summary = super::step_summary(&plan);
        assert!(summary.contains("| dependency | 0 | required by changed |"));
        assert!(summary.contains("| changed | 0 | changed (changed/Chart.yaml) |"));
        assert!(summary.contains("| explicit | 0 | explicit |"));
        let text_summary = super::summary(&plan);
        assert!(text_summary.contains("dependency (wave 0, required by changed)"));
    }

    #[test]
    fn dependency_only_plan_has_no_matrix_targets() {
        let plan = sample_plan(vec![sample_app(
            "dependency",
            SelectionReason::DependencyOf(AppName::new("changed").expect("valid app name")),
        )]);
        assert_eq!(super::matrix(&plan), serde_json::json!({"include": []}));
        assert!(!super::has_matrix_targets(&plan));
        assert_eq!(
            super::to_json(&plan).expect("serialize plan JSON")["has_apps"],
            serde_json::json!(false)
        );
        let output = super::github_output(&plan);
        assert!(output.contains(r#"matrix={"include":[]}"#));
        assert!(output.contains("has_apps=false"));
    }

    #[test]
    fn github_output_and_step_summary_include_apps() {
        let plan = sample_plan(vec![sample_app(
            "alpha",
            SelectionReason::Changed(vec![PathBuf::from("alpha/Chart.yaml")]),
        )]);
        let output = super::github_output(&plan);
        assert!(output.contains(r#"matrix={"include":[{"app":"alpha"}]}"#));
        assert!(output.contains("has_apps=true"));
        let summary = super::step_summary(&plan);
        assert!(summary.contains("| alpha | 0 | changed (alpha/Chart.yaml) |"));
        assert!(summary.contains("1 app(s) selected"));
    }

    #[test]
    fn outputs_append_to_existing_files() {
        let dir = tempfile::tempdir().expect("create temporary directory");
        let output = dir.path().join("github-output");
        let summary = dir.path().join("summary.md");
        std::fs::write(&output, "existing=1\n").expect("write GitHub output");
        std::fs::write(&summary, "# previous\n").expect("write step summary");

        let plan = sample_plan(vec![sample_app("alpha", SelectionReason::All)]);
        super::write_github_output(&plan, &output).expect("write GitHub output");
        super::append_step_summary(&plan, &summary).expect("append step summary");

        let output = std::fs::read_to_string(&output).expect("read GitHub output");
        assert!(output.starts_with("existing=1\n"));
        assert!(output.contains("has_apps=true"));
        let summary = std::fs::read_to_string(&summary).expect("read step summary");
        assert!(summary.starts_with("# previous\n"));
        assert!(summary.contains("## Astrarium plan"));
    }

    #[test]
    fn json_envelope_contains_the_matrix() {
        let plan = sample_plan(vec![sample_app("alpha", SelectionReason::All)]);
        let value = super::to_json(&plan).expect("serialize plan JSON");
        assert_eq!(
            value["matrix"],
            serde_json::json!({"include": [{"app": "alpha"}]})
        );
        assert_eq!(value["apps"][0]["name"], "alpha");
    }

    #[test]
    fn output_error_names_what_and_path() {
        let dir = tempfile::tempdir().expect("create temporary directory");
        let missing = dir.path().join("missing").join("github-output");
        let plan = sample_plan(Vec::new());
        let error = super::write_github_output(&plan, &missing)
            .expect_err("missing output directory rejected");
        assert!(error.to_string().starts_with(&format!(
            "failed to write GitHub output {}: ",
            missing.display()
        )));
    }
}
