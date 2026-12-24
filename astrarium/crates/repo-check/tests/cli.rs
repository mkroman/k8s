//! CLI integration tests for `repo-check`.
//!
//! The real-repository smoke test is ignored by default because it needs
//! `helm`, `kustomize`, `kubeconform`, `yamllint` and network access. Run it
//! explicitly with:
//!
//! ```text
//! cargo test --locked -p repo-check --test cli -- --ignored
//! ```

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt as _;
use predicates::str::contains;

fn binary() -> Command {
    Command::cargo_bin("repo-check").expect("repo-check binary")
}

fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn tool_available(program: &str, argument: &str) -> bool {
    std::process::Command::new(program)
        .arg(argument)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
fn schema_cli_writes_checks_and_prints_the_schema() {
    let directory = tempfile::tempdir().expect("tempdir");
    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["schema", "apps-values", "--write"])
        .assert()
        .success()
        .stdout(contains("Wrote apps/values.schema.json"));
    let schema_path = directory.path().join("apps/values.schema.json");
    let written = std::fs::read_to_string(&schema_path).expect("written schema");
    assert_eq!(
        written,
        repo_check::schema::rendered_schema().expect("rendered schema")
    );

    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["schema", "apps-values", "--check"])
        .assert()
        .success()
        .stdout(contains("is up to date"));

    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["schema", "apps-values"])
        .assert()
        .success()
        .stdout(contains("\"$schema\""));
    let parsed: serde_json::Value = serde_json::from_str(&written).expect("valid schema JSON");
    assert_eq!(parsed, astrarium_suite::values_catalog_schema());
    assert_eq!(
        parsed["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    assert!(parsed["$defs"].is_object());
    assert!(parsed.get("definitions").is_none());
}

#[test]
fn schema_e2e_cli_writes_checks_and_prints_the_e2e_schema() {
    let directory = tempfile::tempdir().expect("tempdir");
    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["schema", "e2e", "--write"])
        .assert()
        .success()
        .stdout(contains("Wrote e2e/schema.json"));
    let schema_path = directory.path().join("e2e/schema.json");
    let written = std::fs::read_to_string(&schema_path).expect("written e2e schema");
    assert_eq!(
        written,
        repo_check::schema::rendered_e2e_schema().expect("rendered e2e schema")
    );

    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["schema", "e2e", "--check"])
        .assert()
        .success()
        .stdout(contains("is up to date"));

    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["schema", "e2e"])
        .assert()
        .success()
        .stdout(contains("\"E2eApp\""));
    let parsed: serde_json::Value = serde_json::from_str(&written).expect("valid e2e schema JSON");
    assert_eq!(parsed, astrarium_suite::e2e_file_schema());
    assert_eq!(
        parsed["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    assert!(parsed["$defs"].is_object());
    assert!(parsed.get("definitions").is_none());
}

#[test]
fn schema_cli_check_exits_nonzero_for_a_stale_schema() {
    let directory = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(directory.path().join("apps")).expect("apps directory");
    std::fs::write(
        directory.path().join("apps/values.schema.json"),
        "{\n  \"stale\": true\n}\n",
    )
    .expect("stale schema");
    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["schema", "apps-values", "--check"])
        .assert()
        .failure()
        .code(1)
        .stderr(contains("is stale").and(contains("first difference at line 2")));
}

#[test]
fn check_cli_handles_empty_repositories_without_external_tools() {
    let directory = tempfile::tempdir().expect("tempdir");
    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["check", "--only", "yaml"])
        .assert()
        .success()
        .stdout(contains("No YAML files to lint.").and(contains("Found 0 issue(s)")));

    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["check", "--only", "kustomize"])
        .assert()
        .success()
        .stdout(
            contains("No Kustomizations found.")
                .and(contains("kustomize: ok (0 check(s))"))
                .and(contains("Found 0 issue(s)")),
        );

    std::fs::create_dir_all(directory.path().join("apps")).expect("apps directory");
    std::fs::write(
        directory.path().join("apps/values.yaml"),
        "applications: []\napplicationSets: []\n",
    )
    .expect("catalogue");
    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["check", "--only", "helm"])
        .assert()
        .success()
        .stdout(contains("helm: ok (0 check(s))").and(contains("Found 0 issue(s)")));

    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["check", "--only", "not-a-stage"])
        .assert()
        .failure();
}

#[test]
fn check_cli_reports_missing_catalogue_as_a_finding() {
    let directory = tempfile::tempdir().expect("tempdir");
    binary()
        .args(["--root"])
        .arg(directory.path())
        .args(["check", "--only", "helm"])
        .assert()
        .failure()
        .code(1)
        .stdout(
            contains("Found 1 issue(s)")
                .and(contains("apps/values.yaml"))
                .and(contains("failed to read catalogue")),
        );
}

fn can_run_real_repository_smoke() -> bool {
    let root = repository_root();
    if !root.join("apps/values.yaml").is_file() {
        return false;
    }
    [
        ("helm", "version"),
        ("kustomize", "version"),
        ("kubeconform", "-v"),
        ("yamllint", "--version"),
    ]
    .into_iter()
    .all(|(program, argument)| tool_available(program, argument))
}

#[test]
#[ignore = "requires helm/kustomize/kubeconform/yamllint and network access; run explicitly"]
fn smoke_real_repository_full_check_when_tools_are_available() {
    if !can_run_real_repository_smoke() {
        return;
    }
    let root = repository_root();
    binary()
        .args(["--root"])
        .arg(&root)
        .arg("check")
        .timeout(Duration::from_mins(15))
        .assert()
        .success()
        .stdout(
            contains("yaml: ok")
                .and(contains("kustomize: ok"))
                .and(contains("helm: ok"))
                .and(contains("policies: ok"))
                .and(contains("Found 0 issue(s)")),
        );
}
