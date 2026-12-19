//! End-to-end CLI tests over temporary repository fixtures.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use revendor_core::Catalog;
use revendor_core::digest;
use revendor_core::lock::{DigestKind, LOCK_FORMAT, Lock};
use revendor_live::{DependencySourceSpec, DiscoveredDependency};
use serde_json::Value;
use tempfile::TempDir;

const CATALOG: &str = r#"
[settings]
dependency_lock_dir = "revendor/dependency-locks"

[settings.dependencies]
max_bump = "minor"
min_age = "0s"
ready_after = "10m"

[managers]
enable = ["helm"]

[[declarations]]
file = "apps/demo/values.yaml"
path = ["image", "tag"]
source = { kind = "github.release", repository = "owner/demo", tag = "v{version}" }
requires_images = ["ghcr.io/owner/demo"]
proof = { kind = "helm.render", chart = "charts/demo", release = "demo", values = ["values.yaml"] }
max_bump = "patch"
min_age = "1h"
ready_after = "5m"
dependency = "demo"
"#;

fn write(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture directory");
    }
    fs::write(path, content).expect("write fixture file");
}

fn base_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_revendor"));
    command
        .env_remove("REVENDOR_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_TOKEN")
        .env("PATH", "/nonexistent");
    command
}

fn run_revendor(root: &Path, args: &[&str]) -> Output {
    base_command()
        .arg("--repo-root")
        .arg(root)
        .arg("--catalog")
        .arg("catalog.toml")
        .args(args)
        .output()
        .expect("run revendor")
}

fn fixture() -> TempDir {
    let directory = tempfile::tempdir().expect("tempdir");
    write(directory.path(), "catalog.toml", CATALOG);
    write(
        directory.path(),
        "apps/demo/values.yaml",
        "image:\n  tag: \"1.2.3\"\n",
    );
    fs::create_dir_all(directory.path().join("revendor/locks")).expect("create lock directory");
    directory
}

fn lock_with_recipe_hash(recipe_hash: &str) -> String {
    format!(
        r#"format = 1
tool_version = "0.2.7"
name = "demo"
recipe_hash = "{recipe_hash}"
version = "1.2.3"
tag = "v1.2.3"
source_ref = "github.release:1"

[[artifacts]]
name = "app"
registry = "ghcr.io"
repository = "owner/demo"
tag = "v1.2.3"
digest = "sha256:{ones}"

[[occurrences]]
file = "apps/demo/values.yaml"
adapter = "helm.values.version"
adapter_version = 1
representation = "version"

[occurrences.locator]
kind = "yaml-scalar"
path = ["image", "tag"]

[occurrences.observed]
raw = "1.2.3"
version = "1.2.3"

[[proofs]]
kind = "helm.render"
basis = "chart"
result = "ok"
"#,
        ones = "b".repeat(64),
    )
}

fn matching_lock(root: &Path) -> String {
    let catalog = Catalog::load(root, "catalog.toml").expect("catalog loads");
    let discovery = revendor_live::discover(root, &catalog).expect("discovery succeeds");
    let dependency = discovery
        .dependencies
        .iter()
        .find(|dependency| dependency.name == "demo")
        .expect("demo dependency discovered");
    lock_with_recipe_hash(
        &revendor_live::recipe_hash(dependency, &catalog.settings.dependencies)
            .expect("recipe hash"),
    )
}

fn orphan_dependency_lock(root: &Path) -> String {
    let catalog = Catalog::load(root, "catalog.toml").expect("catalog loads");
    let dependency = DiscoveredDependency {
        name: "ghost".to_owned(),
        description: None,
        source: DependencySourceSpec::GitHubRelease {
            repository: "owner/ghost".to_owned(),
            tag: "v{version}".to_owned(),
        },
        max_bump: None,
        min_age: None,
        ready_after: None,
        requires_images: Vec::new(),
        proofs: Vec::new(),
        declarations: Vec::new(),
        occurrences: Vec::new(),
    };
    let recipe_hash = revendor_live::recipe_hash(&dependency, &catalog.settings.dependencies)
        .expect("recipe hash");
    format!(
        "format = 1\ntool_version = \"0.2.7\"\nname = \"ghost\"\nrecipe_hash = \"{recipe_hash}\"\nversion = \"1.0.0\"\ntag = \"v1.0.0\"\n"
    )
}

fn orphan_component_lock(name: &str) -> String {
    let lock = Lock {
        format: LOCK_FORMAT,
        tool_version: "0.2.7".to_owned(),
        name: name.to_owned(),
        version: "1.0.0".to_owned(),
        tag: "v1.0.0".to_owned(),
        commit: "a".repeat(40),
        verified: true,
        digest: format!("sha256:{}", "b".repeat(64)),
        digest_kind: DigestKind::Asset,
        source_ref: "release-asset:1".to_owned(),
        file: format!("{name}/manifests/{name}-v1.0.0.yaml"),
        size: 1,
        hold: false,
    };
    lock.to_toml().expect("serialize lock")
}

fn write_lock(root: &Path, name: &str, content: &str) {
    write(
        root,
        &format!("revendor/dependency-locks/{name}.toml"),
        content,
    );
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "revendor failed: status={} stdout={:?} stderr={:?}",
        output.status,
        stdout(output),
        stderr(output)
    );
}

fn assert_failure(output: &Output) {
    assert!(
        !output.status.success(),
        "revendor unexpectedly succeeded: status={} stdout={:?} stderr={:?}",
        output.status,
        stdout(output),
        stderr(output)
    );
}

#[test]
fn discover_supports_global_json_and_prints_human_summary() {
    let directory = fixture();
    for arguments in [["discover", "--json"], ["--json", "discover"]] {
        let output = run_revendor(directory.path(), &arguments);
        assert_success(&output);
        let value: Value = serde_json::from_slice(&output.stdout).expect("discover JSON");
        assert_eq!(value["dependencies"][0]["name"], "demo");
        assert_eq!(
            value["dependencies"][0]["occurrences"][0]["adapter"],
            "helm.values.version"
        );
        assert_eq!(
            value["dependencies"][0]["occurrences"][0]["observed"]["raw"],
            "1.2.3"
        );
    }

    let output = run_revendor(directory.path(), &["discover"]);
    assert_success(&output);
    let rendered = stdout(&output);
    assert!(rendered.contains("dependency demo"), "{rendered}");
    assert!(
        rendered.contains("source: declaration github.release owner/demo (tag v{version})"),
        "{rendered}"
    );
    assert!(
        rendered.contains("policy: max_bump=patch min_age=1h ready_after=5m"),
        "{rendered}"
    );
    assert!(
        rendered
            .contains("proofs: helm.render chart=charts/demo release=demo values=[values.yaml]"),
        "{rendered}"
    );
    assert!(
        rendered.contains("requires_images: ghcr.io/owner/demo"),
        "{rendered}"
    );
    assert!(
        rendered.contains("file: apps/demo/values.yaml"),
        "{rendered}"
    );
    assert!(
        rendered.contains("locator: yaml-scalar image.tag"),
        "{rendered}"
    );
    assert!(
        rendered.contains("adapter: helm.values.version@1"),
        "{rendered}"
    );
    assert!(
        rendered.contains("representation: version pin: none"),
        "{rendered}"
    );
    assert!(
        rendered.contains("observed: raw=1.2.3 version=1.2.3 tag=- digest=-"),
        "{rendered}"
    );
}

#[test]
fn discover_reports_empty_discovery_clearly() {
    let directory = tempfile::tempdir().expect("tempdir");
    write(
        directory.path(),
        "catalog.toml",
        r#"
[managers]
enable = ["none"]

[[declarations]]
file = "apps/demo/values.yaml"
path = ["image", "tag"]
source = { kind = "github.release", repository = "owner/demo", tag = "v{version}" }
"#,
    );
    write(
        directory.path(),
        "apps/demo/values.yaml",
        "image:\n  tag: \"1.2.3\"\n",
    );

    let output = run_revendor(directory.path(), &["discover"]);
    assert_success(&output);
    assert_eq!(stdout(&output), "no live dependencies discovered\n");

    let output = run_revendor(directory.path(), &["discover", "--json"]);
    assert_success(&output);
    let value: Value = serde_json::from_slice(&output.stdout).expect("discover JSON");
    assert_eq!(value, serde_json::json!({ "dependencies": [] }));
}

#[test]
fn explain_prints_json_wrapper_human_policy_and_lock_details() {
    let directory = fixture();
    write_lock(directory.path(), "demo", &matching_lock(directory.path()));

    for arguments in [["explain", "demo", "--json"], ["--json", "explain", "demo"]] {
        let output = run_revendor(directory.path(), &arguments);
        assert_success(&output);
        let value: Value = serde_json::from_slice(&output.stdout).expect("explain JSON");
        assert_eq!(value["dependency"]["name"], "demo");
        assert_eq!(
            value["dependency"]["declarations"][0]["file"],
            "apps/demo/values.yaml"
        );
        assert_eq!(value["lock"]["version"], "1.2.3");
        assert_eq!(value["lock"]["artifacts"][0]["name"], "app");
        assert_eq!(value["lock"]["proofs"][0]["kind"], "helm.render");
    }

    let output = run_revendor(directory.path(), &["explain", "demo"]);
    assert_success(&output);
    let rendered = stdout(&output);
    assert!(rendered.contains("dependency demo"), "{rendered}");
    assert!(
        rendered.contains("source: declaration github.release owner/demo (tag v{version})"),
        "{rendered}"
    );
    assert!(
        rendered.contains("policy defaults: max_bump=minor min_age=0s ready_after=10m"),
        "{rendered}"
    );
    assert!(
        rendered.contains("policy overrides: max_bump=patch min_age=1h ready_after=5m"),
        "{rendered}"
    );
    assert!(
        rendered.contains("policy effective: max_bump=patch min_age=1h ready_after=5m"),
        "{rendered}"
    );
    assert!(
        rendered
            .contains("proofs: helm.render chart=charts/demo release=demo values=[values.yaml]"),
        "{rendered}"
    );
    assert!(
        rendered.contains("requires_images: ghcr.io/owner/demo"),
        "{rendered}"
    );
    assert!(
        rendered.contains("locator: yaml-scalar image.tag"),
        "{rendered}"
    );
    assert!(
        rendered.contains("representation: version pin: none"),
        "{rendered}"
    );
    assert!(
        rendered.contains("lock: present (revendor/dependency-locks/demo.toml)"),
        "{rendered}"
    );
    assert!(
        rendered.contains("version: 1.2.3 (tag v1.2.3)"),
        "{rendered}"
    );
    assert!(
        rendered.contains(&format!(
            "- app: ghcr.io/owner/demo:v1.2.3@sha256:{} kind=-",
            "b".repeat(64)
        )),
        "{rendered}"
    );
    assert!(
        rendered.contains("- helm.render basis=chart result=ok"),
        "{rendered}"
    );

    fs::remove_file(directory.path().join("revendor/dependency-locks/demo.toml"))
        .expect("remove lock");
    let output = run_revendor(directory.path(), &["explain", "demo"]);
    assert_success(&output);
    let missing = stdout(&output);
    assert!(
        missing.contains("lock: missing (revendor/dependency-locks/demo.toml)"),
        "{missing}"
    );

    let output = run_revendor(directory.path(), &["explain", "demo", "--json"]);
    assert_success(&output);
    let value: Value = serde_json::from_slice(&output.stdout).expect("explain JSON");
    assert!(value["lock"].is_null(), "lock should be absent: {value}");
}

#[test]
fn explain_unknown_target_lists_available_dependencies() {
    let directory = fixture();
    let output = run_revendor(directory.path(), &["explain", "missing"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("unknown dependency \"missing\""), "{error}");
    assert!(error.contains("available dependencies: demo"), "{error}");
}

#[test]
fn explain_unknown_target_reports_empty_discovery() {
    let directory = tempfile::tempdir().expect("tempdir");
    write(
        directory.path(),
        "catalog.toml",
        r#"
[managers]
enable = ["none"]

[[declarations]]
file = "apps/demo/values.yaml"
path = ["image", "tag"]
source = { kind = "github.release", repository = "owner/demo", tag = "v{version}" }
"#,
    );
    write(
        directory.path(),
        "apps/demo/values.yaml",
        "image:\n  tag: \"1.2.3\"\n",
    );

    let output = run_revendor(directory.path(), &["explain", "missing"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("unknown dependency \"missing\""), "{error}");
    assert!(
        error.contains("no live dependencies were discovered"),
        "{error}"
    );
}

fn component_fixture() -> TempDir {
    let directory = tempfile::tempdir().expect("tempdir");
    write(
        directory.path(),
        "catalog.toml",
        r#"
[settings]
lock_dir = "revendor/locks"

[[components]]
name = "demo"
repository = "example/demo"
file = "demo/manifests/demo-v{version}.yaml"
references = ["demo/kustomization.yaml"]
owned = ["demo/manifests/demo-v*.yaml"]
source = { kind = "release-asset", asset = "demo.yaml" }
"#,
    );
    let bytes = b"kind: Service\n";
    write(
        directory.path(),
        "demo/manifests/demo-v1.0.0.yaml",
        "kind: Service\n",
    );
    write(
        directory.path(),
        "demo/kustomization.yaml",
        "resources:\n  - ./manifests/demo-v1.0.0.yaml\n",
    );
    let lock = Lock {
        format: LOCK_FORMAT,
        tool_version: "0.2.7".to_owned(),
        name: "demo".to_owned(),
        version: "1.0.0".to_owned(),
        tag: "v1.0.0".to_owned(),
        commit: "a".repeat(40),
        verified: true,
        digest: format!("sha256:{}", digest::sha256_hex(bytes)),
        digest_kind: DigestKind::Asset,
        source_ref: "release-asset:1".to_owned(),
        file: "demo/manifests/demo-v1.0.0.yaml".to_owned(),
        size: bytes.len() as u64,
        hold: false,
    };
    write(
        directory.path(),
        "revendor/locks/demo.toml",
        &lock.to_toml().expect("serialize lock"),
    );
    directory
}

#[test]
fn check_preserves_component_only_output_without_live_config() {
    let directory = component_fixture();
    let output = run_revendor(directory.path(), &["check"]);
    assert_success(&output);
    assert_eq!(stdout(&output), "1 component(s) checked, no issues\n");
    assert_eq!(stderr(&output), "");
}

#[test]
fn check_ignores_existing_dependency_lock_dir_for_component_only_catalog() {
    let directory = component_fixture();
    fs::create_dir_all(directory.path().join("revendor/locks/dependencies"))
        .expect("create dependency lock directory");

    let output = run_revendor(directory.path(), &["check"]);
    assert_success(&output);
    assert_eq!(stdout(&output), "1 component(s) checked, no issues\n");
    assert_eq!(stderr(&output), "");
}

#[test]
fn check_rejects_dependency_lock_dir_equal_to_component_lock_dir() {
    let directory = fixture();
    write(
        directory.path(),
        "catalog.toml",
        &CATALOG.replace(
            "dependency_lock_dir = \"revendor/dependency-locks\"",
            "dependency_lock_dir = \"revendor/locks\"",
        ),
    );
    write(
        directory.path(),
        "revendor/locks/demo.toml",
        &matching_lock(directory.path()),
    );

    let output = run_revendor(directory.path(), &["check"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(
        error.contains("must differ from component lock_dir"),
        "{error}"
    );
    assert!(!error.contains("dependency lock \"demo\""), "{error}");
}

#[test]
fn check_declaration_only_catalog_without_component_lock_dir_succeeds() {
    let directory = tempfile::tempdir().expect("tempdir");
    write(directory.path(), "catalog.toml", CATALOG);
    write(
        directory.path(),
        "apps/demo/values.yaml",
        "image:\n  tag: \"1.2.3\"\n",
    );
    write_lock(directory.path(), "demo", &matching_lock(directory.path()));
    assert!(
        !directory.path().join("revendor/locks").exists(),
        "fixture must not create the component lock directory"
    );

    let output = run_revendor(directory.path(), &["check"]);
    assert_success(&output);
    assert!(
        stdout(&output).contains(
            "0 component(s), 1 live dependencies, 1 dependency lock(s) checked, no issues"
        ),
        "{}",
        stdout(&output)
    );
    assert_eq!(stderr(&output), "");
}

#[test]
fn check_declaration_only_catalog_rejects_orphan_and_malformed_component_locks() {
    let directory = tempfile::tempdir().expect("tempdir");
    write(directory.path(), "catalog.toml", CATALOG);
    write(
        directory.path(),
        "apps/demo/values.yaml",
        "image:\n  tag: \"1.2.3\"\n",
    );
    write_lock(directory.path(), "demo", &matching_lock(directory.path()));
    fs::create_dir_all(directory.path().join("revendor/locks"))
        .expect("create component lock directory");

    write(
        directory.path(),
        "revendor/locks/orphan.toml",
        &orphan_component_lock("orphan"),
    );
    let output = run_revendor(directory.path(), &["check"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("component=orphan"), "{error}");
    assert!(
        error.contains("lock has no matching catalog component"),
        "{error}"
    );

    fs::remove_file(directory.path().join("revendor/locks/orphan.toml"))
        .expect("remove orphan lock");
    write(
        directory.path(),
        "revendor/locks/malformed.toml",
        "not valid toml [[[",
    );
    let output = run_revendor(directory.path(), &["check"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("component=malformed"), "{error}");
    assert!(error.contains("invalid TOML"), "{error}");
    assert!(error.contains("malformed.toml"), "{error}");
}

#[test]
fn check_accepts_matching_lock_and_ignores_unaccepted_discovered_occurrences() {
    let directory = fixture();
    write_lock(directory.path(), "demo", &matching_lock(directory.path()));
    let output = run_revendor(directory.path(), &["check"]);
    assert_success(&output);
    assert!(
        stdout(&output).contains(
            "0 component(s), 1 live dependencies, 1 dependency lock(s) checked, no issues"
        ),
        "{}",
        stdout(&output)
    );
    assert_eq!(stderr(&output), "");

    write(
        directory.path(),
        "catalog.toml",
        &format!(
            "{CATALOG}\n[[declarations]]\nfile = \"apps/other/values.yaml\"\npath = [\"image\", \"tag\"]\nsource = {{ kind = \"github.release\", repository = \"owner/demo\", tag = \"v{{version}}\" }}\n"
        ),
    );
    write(
        directory.path(),
        "apps/other/values.yaml",
        "image:\n  tag: \"1.2.3\"\n",
    );
    write_lock(directory.path(), "demo", &matching_lock(directory.path()));
    let output = run_revendor(directory.path(), &["check"]);
    assert_success(&output);
    let rendered = stdout(&output);
    assert!(
        rendered.contains("1 live dependencies, 1 dependency lock(s)"),
        "{rendered}"
    );
    assert_eq!(stderr(&output), "");
}

#[test]
fn check_reports_lock_drift_and_missing_locked_occurrences() {
    let directory = fixture();
    write_lock(directory.path(), "demo", &matching_lock(directory.path()));
    write(
        directory.path(),
        "apps/demo/values.yaml",
        "image:\n  tag: \"1.2.4\"\n",
    );
    let output = run_revendor(directory.path(), &["check"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("dependency=demo"), "{error}");
    assert!(error.contains("drifted from discovery"), "{error}");
    assert!(error.contains("observed.raw"), "{error}");
    let rendered = stdout(&output);
    assert!(rendered.contains("issue(s) found"), "{rendered}");

    write(
        directory.path(),
        "apps/demo/values.yaml",
        "image:\n  tag: \"1.2.3\"\n",
    );
    write_lock(
        directory.path(),
        "demo",
        &matching_lock(directory.path())
            .replace("apps/demo/values.yaml", "apps/missing/values.yaml"),
    );
    let output = run_revendor(directory.path(), &["check"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(
        error.contains("missing from discovered occurrences"),
        "{error}"
    );
}

#[test]
fn check_reports_adapter_version_artifact_and_observed_version_drift() {
    let directory = fixture();
    let base = matching_lock(directory.path());
    let cases = [
        (
            "adapter_version",
            base.replace("adapter_version = 1", "adapter_version = 2"),
            "adapter_version: locked 2 discovered 1",
        ),
        (
            "artifact",
            base.replace(
                "representation = \"version\"\n",
                "representation = \"version\"\nartifact = \"app\"\n",
            ),
            "artifact: locked app discovered none",
        ),
        (
            "observed.version",
            base.replace(
                "[occurrences.observed]\nraw = \"1.2.3\"\nversion = \"1.2.3\"",
                "[occurrences.observed]\nraw = \"1.2.3\"\nversion = \"1.2.4\"",
            ),
            "observed.version: locked 1.2.4 discovered 1.2.3",
        ),
    ];
    for (field, lock, expected) in cases {
        write_lock(directory.path(), "demo", &lock);
        let output = run_revendor(directory.path(), &["check"]);
        assert!(!output.status.success(), "{field}: check should fail");
        let error = stderr(&output);
        assert!(error.contains("drifted from discovery"), "{field}: {error}");
        assert!(error.contains(expected), "{field}: {error}");
    }
}

#[test]
fn check_reports_live_discovery_errors_as_issues() {
    let directory = fixture();
    write(
        directory.path(),
        "apps/demo/values.yaml",
        "image:\n  tag: [unterminated\n",
    );
    let output = run_revendor(directory.path(), &["check"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(
        error.contains("live dependency discovery failed"),
        "{error}"
    );
    assert!(error.contains("apps/demo/values.yaml"), "{error}");
    let rendered = stdout(&output);
    assert!(rendered.contains("issue(s) found"), "{rendered}");
}

#[test]
fn check_reports_missing_declaration_lock_orphan_and_invalid_lock() {
    let directory = fixture();
    let output = run_revendor(directory.path(), &["check"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("no dependency lock"), "{error}");
    assert!(
        error.contains("no dependency lock at revendor/dependency-locks/demo.toml"),
        "{error}"
    );
    assert!(
        error.contains("live dependency adoption is not implemented yet"),
        "{error}"
    );
    assert!(!error.contains("revendor adopt demo"), "{error}");

    write_lock(directory.path(), "demo", &matching_lock(directory.path()));
    write_lock(
        directory.path(),
        "ghost",
        &orphan_dependency_lock(directory.path()),
    );
    let output = run_revendor(directory.path(), &["check"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("dependency=ghost"), "{error}");
    assert!(
        error.contains("dependency lock has no matching discovered dependency"),
        "{error}"
    );

    fs::remove_file(
        directory
            .path()
            .join("revendor/dependency-locks/ghost.toml"),
    )
    .expect("remove ghost lock");
    write_lock(directory.path(), "demo", "not valid toml [[[");
    let output = run_revendor(directory.path(), &["check"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("dependency=demo"), "{error}");
    assert!(error.contains("dependency lock \"demo\""), "{error}");
}

#[test]
fn check_reports_recipe_drift_when_declaration_source_policy_or_proof_changes() {
    let directory = fixture();
    write_lock(directory.path(), "demo", &matching_lock(directory.path()));
    let variants = [
        (
            "source",
            CATALOG.replace(
                "repository = \"owner/demo\"",
                "repository = \"owner/other\"",
            ),
        ),
        (
            "policy",
            CATALOG.replace("max_bump = \"patch\"", "max_bump = \"major\""),
        ),
        (
            "proof",
            CATALOG.replace("release = \"demo\"", "release = \"other\""),
        ),
    ];
    for (field, catalog) in variants {
        write(directory.path(), "catalog.toml", &catalog);
        let output = run_revendor(directory.path(), &["check"]);
        assert!(!output.status.success(), "{field}: check should fail");
        let error = stderr(&output);
        assert!(error.contains("dependency=demo"), "{field}: {error}");
        assert!(error.contains("recipe"), "{field}: {error}");
        assert!(error.contains("expected recipe_hash"), "{field}: {error}");
    }
}

#[test]
fn check_rejects_malformed_recipe_hash() {
    let directory = fixture();
    write_lock(
        directory.path(),
        "demo",
        &lock_with_recipe_hash("sha256:xyz"),
    );
    let output = run_revendor(directory.path(), &["check"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("dependency=demo"), "{error}");
    assert!(error.contains("recipe_hash"), "{error}");
    assert!(
        error.contains("is not sha256:<64 lowercase hex>"),
        "{error}"
    );
    assert!(!error.contains("recipe drifted"), "{error}");
}

#[cfg(unix)]
#[test]
fn check_and_explain_reject_symlinked_dependency_lock_file_outside_root() {
    use std::os::unix::fs::symlink;

    let directory = fixture();
    let outside = tempfile::tempdir().expect("outside tempdir");
    let external_lock = outside.path().join("demo.toml");
    let external = matching_lock(directory.path()).replace(
        "tool_version = \"0.2.7\"",
        "tool_version = \"EXTERNAL_MARKER\"",
    );
    fs::write(&external_lock, external).expect("write external lock");
    let lock_dir = directory.path().join("revendor/dependency-locks");
    fs::create_dir_all(&lock_dir).expect("create dependency lock directory");
    symlink(&external_lock, lock_dir.join("demo.toml")).expect("symlink lock file");

    let output = run_revendor(directory.path(), &["check"]);
    assert!(
        !output.status.success(),
        "check must reject a symlinked lock file"
    );
    let error = stderr(&output);
    assert!(error.contains("symlink"), "{error}");
    assert!(!error.contains("EXTERNAL_MARKER"), "{error}");
    let rendered = stdout(&output);
    assert!(!rendered.contains("EXTERNAL_MARKER"), "{rendered}");

    let explain_cases: [&[&str]; 2] = [&["explain", "demo"], &["explain", "demo", "--json"]];
    for arguments in explain_cases {
        let output = run_revendor(directory.path(), arguments);
        assert!(
            !output.status.success(),
            "explain must reject a symlinked lock file"
        );
        let error = stderr(&output);
        assert!(error.contains("symlink"), "{error}");
        assert!(!error.contains("EXTERNAL_MARKER"), "{error}");
        let rendered = stdout(&output);
        assert!(!rendered.contains("EXTERNAL_MARKER"), "{rendered}");
    }
}

#[cfg(unix)]
#[test]
fn check_and_explain_reject_symlinked_dependency_lock_directory_outside_root() {
    use std::os::unix::fs::symlink;

    let directory = fixture();
    let outside = tempfile::tempdir().expect("outside tempdir");
    let external = matching_lock(directory.path()).replace(
        "tool_version = \"0.2.7\"",
        "tool_version = \"EXTERNAL_MARKER\"",
    );
    fs::write(outside.path().join("demo.toml"), external).expect("write external lock");
    symlink(
        outside.path(),
        directory.path().join("revendor/dependency-locks"),
    )
    .expect("symlink lock directory");

    let output = run_revendor(directory.path(), &["check"]);
    assert!(
        !output.status.success(),
        "check must reject a symlinked lock directory"
    );
    let error = stderr(&output);
    assert!(error.contains("symlink"), "{error}");
    assert!(!error.contains("EXTERNAL_MARKER"), "{error}");
    let rendered = stdout(&output);
    assert!(!rendered.contains("EXTERNAL_MARKER"), "{rendered}");

    let explain_cases: [&[&str]; 2] = [&["explain", "demo"], &["explain", "demo", "--json"]];
    for arguments in explain_cases {
        let output = run_revendor(directory.path(), arguments);
        assert!(
            !output.status.success(),
            "explain must reject a symlinked lock directory"
        );
        let error = stderr(&output);
        assert!(error.contains("symlink"), "{error}");
        assert!(!error.contains("EXTERNAL_MARKER"), "{error}");
        let rendered = stdout(&output);
        assert!(!rendered.contains("EXTERNAL_MARKER"), "{rendered}");
    }
}
