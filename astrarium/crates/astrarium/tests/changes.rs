//! CLI integration tests for `astrarium changes`.

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use gix::ObjectId;
use gix::Repository;
use gix::actor::SignatureRef;
use gix::bstr::BStr;
use gix::objs::Blob;
use gix::objs::tree::EntryKind;
use gix::refs::FullName;
use gix::refs::transaction::PreviousValue;
use gix::refs::transaction::RefEdit;
use serde_json::Value;
use tempfile::TempDir;

const CONFIG: &str = r#"
schema_version = 1

[scopes.helm]
selector = "charts"
full_on = ["apps/values.yaml"]

[scopes.yaml]
selector = "paths"
include = ["**/*.yaml", "**/*.yml"]
exclude = ["**/templates/**"]

[scopes.kustomize]
selector = "kustomizations"
"#;

const CONFIG_PATH: &str = ".github/changes.toml";

fn binary() -> Command {
    Command::cargo_bin("astrarium").expect("astrarium binary")
}

struct Repo {
    directory: TempDir,
    repository: Repository,
}

impl Repo {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("tempdir");
        let repository = gix::init(directory.path()).expect("git init");
        Self {
            directory,
            repository,
        }
    }

    fn path(&self) -> &Path {
        self.directory.path()
    }

    fn write_file(&self, relative: &str, source: &str) {
        let path = self.path().join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directories");
        }
        fs::write(path, source).expect("write file");
    }

    fn write_config(&self, source: &str) {
        self.write_file(CONFIG_PATH, source);
    }

    fn event_file(&self, source: &str) -> PathBuf {
        let path = self.path().join("event.json");
        fs::write(&path, source).expect("write event");
        path
    }

    fn create_commit(
        &self,
        tree_parent: Option<ObjectId>,
        files: &[(&str, &str)],
        parents: &[ObjectId],
    ) -> ObjectId {
        self.create_commit_with_links(tree_parent, files, &[], parents)
    }

    fn create_commit_with_links(
        &self,
        tree_parent: Option<ObjectId>,
        files: &[(&str, &str)],
        links: &[(&str, &str)],
        parents: &[ObjectId],
    ) -> ObjectId {
        let tree = tree_parent.map_or_else(
            || self.repository.empty_tree().id,
            |parent| {
                self.repository
                    .find_commit(parent)
                    .expect("parent")
                    .tree_id()
                    .expect("tree")
                    .detach()
            },
        );
        let mut editor = self.repository.edit_tree(tree).expect("tree editor");
        for (path, contents) in files {
            let blob = self
                .repository
                .write_object(Blob {
                    data: contents.as_bytes().to_vec(),
                })
                .expect("blob");
            editor
                .upsert(*path, EntryKind::Blob, blob.detach())
                .expect("upsert");
        }
        for (path, target) in links {
            let blob = self
                .repository
                .write_object(Blob {
                    data: target.as_bytes().to_vec(),
                })
                .expect("link blob");
            editor
                .upsert(*path, EntryKind::Link, blob.detach())
                .expect("upsert link");
        }
        let tree = editor.write().expect("write tree").detach();
        let name: &BStr = "test".into();
        let email: &BStr = "test@example.com".into();
        let signature = SignatureRef {
            name,
            email,
            time: "1700000000 +0000",
        };
        let commit = self
            .repository
            .new_commit_as(
                signature,
                signature,
                "test commit",
                tree,
                parents.iter().copied(),
            )
            .expect("commit");
        commit.id
    }

    fn commit(&self, parent: Option<ObjectId>, files: &[(&str, &str)]) -> ObjectId {
        self.commit_with_links(parent, files, &[])
    }

    fn commit_with_links(
        &self,
        parent: Option<ObjectId>,
        files: &[(&str, &str)],
        links: &[(&str, &str)],
    ) -> ObjectId {
        let parents: Vec<ObjectId> = parent.into_iter().collect();
        let id = self.create_commit_with_links(parent, files, links, &parents);
        self.set_ref("refs/heads/main", id);
        id
    }

    fn merge(&self, first: ObjectId, second: ObjectId, files: &[(&str, &str)]) -> ObjectId {
        let id = self.create_commit(Some(first), files, &[first, second]);
        self.set_ref("refs/heads/main", id);
        id
    }

    fn set_ref(&self, name: &str, id: ObjectId) {
        let reference: FullName = name.try_into().expect("reference name");
        let edit = RefEdit::update(reference, id, PreviousValue::Any, "test".to_owned());
        let name: &BStr = "test".into();
        let email: &BStr = "test@example.com".into();
        let signature = SignatureRef {
            name,
            email,
            time: "1700000000 +0000",
        };
        self.repository
            .edit_references_as([edit], Some(signature))
            .expect("update reference");
    }

    fn raw_command(&self) -> Command {
        let mut command = binary();
        command
            .current_dir(self.path())
            .env_remove("ASTRARIUM_CONFIG")
            .env_remove("GITHUB_EVENT_NAME")
            .env_remove("GITHUB_EVENT_PATH")
            .env_remove("GITHUB_BASE_REF");
        command
    }

    fn command(&self) -> Command {
        let mut command = self.raw_command();
        command.args(["changes", "--config", CONFIG_PATH]);
        command
    }
}

fn parse_single_json(stdout: &[u8]) -> Value {
    serde_json::from_slice(stdout).expect("stdout must contain exactly one JSON document")
}

#[test]
fn json_reports_selected_chart_and_reason() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let base = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    let head = repo.commit(Some(base), &[("demo/Chart.yaml", "v2")]);

    let output = repo
        .command()
        .args(["--scope", "helm", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report = parse_single_json(&output);
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["scope"], "helm");
    assert_eq!(report["base"], base.to_string());
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["decision"], "run");
    assert_eq!(report["targets"], serde_json::json!(["demo"]));
    assert_eq!(report["uncertain"], false);
    assert_eq!(
        report["reasons"],
        serde_json::json!([{"kind": "changed", "paths": ["demo/Chart.yaml"]}])
    );
}

#[test]
fn skip_reports_empty_targets_and_reasons() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let base = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    let head = repo.commit(Some(base), &[]);

    let output = repo
        .command()
        .args(["--scope", "helm", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report = parse_single_json(&output);
    assert_eq!(report["base"], base.to_string());
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["decision"], "skip");
    assert_eq!(report["targets"], serde_json::json!([]));
    assert_eq!(report["reasons"], serde_json::json!([]));
    assert_eq!(report["uncertain"], false);
}

#[test]
fn all_forces_full_run_with_reason_all() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let head = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);

    let output = repo
        .command()
        .args(["--scope", "helm", "--all", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report = parse_single_json(&output);
    assert_eq!(report["decision"], "run_full");
    assert_eq!(report["base"], Value::Null);
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["targets"], serde_json::json!([]));
    assert_eq!(report["uncertain"], false);
    assert_eq!(report["reasons"], serde_json::json!([{"kind": "all"}]));
}

#[test]
fn list_scopes_supports_human_and_json_output() {
    let repo = Repo::new();
    repo.write_config(CONFIG);

    let human = repo
        .command()
        .args(["--list-scopes"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let human = String::from_utf8(human).expect("UTF-8 human output");
    assert_eq!(
        human.lines().collect::<Vec<_>>(),
        vec!["helm", "kustomize", "yaml"]
    );

    let json = repo
        .command()
        .args(["--list-scopes", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let scopes = parse_single_json(&json);
    assert_eq!(scopes, serde_json::json!(["helm", "kustomize", "yaml"]));
}

#[test]
fn unknown_scope_and_invalid_config_fail() {
    let repo = Repo::new();
    repo.write_config(CONFIG);

    repo.command()
        .args(["--scope", "missing", "--json"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("unknown change scope"))
        .stderr(predicates::str::contains("missing"));

    let bad_repo = Repo::new();
    bad_repo.write_config("schema_version = 1\nunknown = true\n");
    bad_repo
        .command()
        .args(["--scope", "helm", "--json"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("unknown field"));

    let bad_pattern = Repo::new();
    bad_pattern.write_config(
        "schema_version = 1\n[scopes.helm]\nselector = \"charts\"\nfull_on = [\"/abs\"]\n",
    );
    bad_pattern
        .command()
        .args(["--scope", "helm", "--json"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("invalid pattern"));

    let missing = Repo::new();
    missing
        .command()
        .args(["--list-scopes"])
        .assert()
        .failure()
        .stderr(predicates::str::contains(CONFIG_PATH));
}

#[test]
fn missing_scope_is_a_usage_error() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    repo.command().args(["--json"]).assert().failure().code(2);
}

#[test]
fn dispatch_is_uncertain_and_warns_on_stderr() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let head = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);

    let output = repo
        .command()
        .env("GITHUB_EVENT_NAME", "workflow_dispatch")
        .args(["--scope", "helm", "--github", "--json"])
        .assert()
        .success()
        .get_output()
        .clone();
    let report = parse_single_json(&output.stdout);
    assert_eq!(report["decision"], "run_full");
    assert_eq!(report["uncertain"], true);
    assert_eq!(report["targets"], serde_json::json!([]));
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["base"], Value::Null);
    assert_eq!(report["reasons"][0]["kind"], "uncertain");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(stderr.contains("warning:"));
}

#[test]
fn push_event_uses_before_commit() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let base = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    let head = repo.commit(Some(base), &[("demo/Chart.yaml", "v2")]);
    let event = repo.event_file(&format!("{{\"before\":\"{base}\"}}"));

    let output = repo
        .command()
        .env("GITHUB_EVENT_NAME", "push")
        .env("GITHUB_EVENT_PATH", &event)
        .args(["--scope", "helm", "--github", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report = parse_single_json(&output);
    assert_eq!(report["base"], base.to_string());
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["decision"], "run");
    assert_eq!(report["targets"], serde_json::json!(["demo"]));
}

#[test]
fn pull_request_merge_commit_uses_first_parent_over_event_base() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let root = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    let main = repo.commit(Some(root), &[("demo/Chart.yaml", "v2")]);
    let feature = repo.create_commit(None, &[("demo/feature.yaml", "feature")], &[root]);
    let merged = repo.merge(main, feature, &[("demo/feature.yaml", "feature")]);
    let event = repo.event_file(&format!(
        "{{\"pull_request\":{{\"base\":{{\"sha\":\"{root}\"}}}}}}"
    ));

    let output = repo
        .command()
        .env("GITHUB_EVENT_NAME", "pull_request")
        .env("GITHUB_EVENT_PATH", &event)
        .args(["--scope", "helm", "--github", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report = parse_single_json(&output);
    assert_eq!(report["base"], main.to_string());
    assert_eq!(report["head"], merged.to_string());
    assert_eq!(report["decision"], "run");
    assert_eq!(report["targets"], serde_json::json!(["demo"]));
}

#[test]
fn explicit_base_overrides_github_event_resolution() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let base = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    let head = repo.commit(Some(base), &[("demo/Chart.yaml", "v2")]);

    let output = repo
        .command()
        .env("GITHUB_EVENT_NAME", "workflow_dispatch")
        .args([
            "--scope",
            "helm",
            "--github",
            "--base",
            &base.to_string(),
            "--head",
            &head.to_string(),
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report = parse_single_json(&output);
    assert_eq!(report["base"], base.to_string());
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["decision"], "run");
    assert_eq!(report["uncertain"], false);
}

#[test]
fn config_change_forces_full_run() {
    let repo = Repo::new();
    let original = format!("{CONFIG}\n# original");
    let updated = format!("{CONFIG}\n# updated");
    repo.write_config(&updated);
    let base = repo.commit(None, &[(CONFIG_PATH, &original), ("demo/Chart.yaml", "v1")]);
    let head = repo.commit(
        Some(base),
        &[(CONFIG_PATH, &updated), ("demo/Chart.yaml", "v2")],
    );

    let output = repo
        .command()
        .args(["--scope", "helm", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report = parse_single_json(&output);
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["decision"], "run_full");
    assert_eq!(report["targets"], serde_json::json!([]));
    assert_eq!(
        report["reasons"],
        serde_json::json!([{"kind": "config_changed", "paths": [CONFIG_PATH]}])
    );
}

#[test]
fn shallow_repository_is_uncertain_with_exit_success() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let base = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    let head = repo.commit(Some(base), &[("demo/Chart.yaml", "v2")]);
    fs::write(repo.path().join(".git/shallow"), format!("{head}\n")).expect("shallow");

    let output = repo
        .command()
        .args(["--scope", "helm", "--base", &base.to_string(), "--json"])
        .assert()
        .success()
        .get_output()
        .clone();
    let report = parse_single_json(&output.stdout);
    assert_eq!(report["decision"], "run_full");
    assert_eq!(report["uncertain"], true);
    assert_eq!(report["targets"], serde_json::json!([]));
    assert_eq!(report["reasons"][0]["kind"], "uncertain");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(stderr.contains("warning:"));
}

#[test]
fn human_output_is_concise() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let base = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    repo.commit(Some(base), &[("demo/Chart.yaml", "v2")]);

    repo.command()
        .args(["--scope", "helm"])
        .assert()
        .success()
        .stdout(predicates::str::contains("scope: helm"))
        .stdout(predicates::str::contains("decision: run"))
        .stdout(predicates::str::contains("targets: demo"))
        .stdout(predicates::str::contains("changed (demo/Chart.yaml)"));
}

#[test]
fn env_config_does_not_override_changes_config() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    repo.write_file(
        "astrarium.toml",
        "schema_version = 1\n[scopes.wrong]\nselector = \"charts\"\n",
    );

    let output = repo
        .raw_command()
        .env("ASTRARIUM_CONFIG", "astrarium.toml")
        .args(["changes", "--list-scopes", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let scopes = parse_single_json(&output);
    assert_eq!(scopes, serde_json::json!(["helm", "kustomize", "yaml"]));
}

#[test]
fn global_config_does_not_override_changes_config() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    repo.write_file(
        "astrarium.toml",
        "schema_version = 1\n[scopes.wrong]\nselector = \"charts\"\n",
    );

    let output = repo
        .raw_command()
        .args([
            "--config",
            "astrarium.toml",
            "changes",
            "--list-scopes",
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let scopes = parse_single_json(&output);
    assert_eq!(scopes, serde_json::json!(["helm", "kustomize", "yaml"]));
}

#[test]
fn changes_config_flag_selects_a_custom_config() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    repo.write_file(
        "config/custom.toml",
        "schema_version = 1\n[scopes.custom]\nselector = \"charts\"\n",
    );

    let output = repo
        .raw_command()
        .args([
            "changes",
            "--config",
            "config/custom.toml",
            "--list-scopes",
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let scopes = parse_single_json(&output);
    assert_eq!(scopes, serde_json::json!(["custom"]));
}

#[test]
fn relative_config_is_loaded_and_tracked_from_the_current_directory() {
    let repo = Repo::new();
    let root_config = "schema_version = 1\n[scopes.root]\nselector = \"charts\"\n";
    let sub_original = format!("{CONFIG}\n# original");
    let sub_updated = format!("{CONFIG}\n# updated");
    let base = repo.commit(
        None,
        &[
            (".github/changes.toml", root_config),
            ("sub/.github/changes.toml", &sub_original),
            ("demo/Chart.yaml", "v1"),
        ],
    );
    let head = repo.commit(Some(base), &[("sub/.github/changes.toml", &sub_updated)]);
    repo.write_file(".github/changes.toml", root_config);
    repo.write_file("sub/.github/changes.toml", &sub_updated);

    let output = repo
        .raw_command()
        .current_dir(repo.path().join("sub"))
        .args([
            "changes",
            "--config",
            CONFIG_PATH,
            "--scope",
            "helm",
            "--base",
            &base.to_string(),
            "--head",
            &head.to_string(),
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report = parse_single_json(&output);
    assert_eq!(report["base"], base.to_string());
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["decision"], "run_full");
    assert_eq!(report["targets"], serde_json::json!([]));
    assert_eq!(report["uncertain"], false);
    assert_eq!(
        report["reasons"],
        serde_json::json!([{
            "kind": "config_changed",
            "paths": ["sub/.github/changes.toml"]
        }])
    );
}

#[cfg(unix)]
#[test]
fn symlinked_config_parent_and_retargeted_config_symlink_are_uncertain() {
    use std::os::unix::fs::symlink;

    let repo = Repo::new();
    let base = repo.commit_with_links(
        None,
        &[
            ("target1.toml", CONFIG),
            ("target2.toml", CONFIG),
            ("demo/Chart.yaml", "v1"),
        ],
        &[(".github", "cfg"), ("cfg/changes.toml", "../target1.toml")],
    );
    let head = repo.commit_with_links(
        Some(base),
        &[],
        &[(".github", "cfg"), ("cfg/changes.toml", "../target2.toml")],
    );
    repo.write_file("target1.toml", CONFIG);
    repo.write_file("target2.toml", CONFIG);
    fs::create_dir_all(repo.path().join("cfg")).expect("create cfg directory");
    symlink("cfg", repo.path().join(".github")).expect("create parent symlink");
    symlink("../target2.toml", repo.path().join("cfg/changes.toml"))
        .expect("create config symlink");

    let output = repo
        .raw_command()
        .args([
            "changes",
            "--config",
            CONFIG_PATH,
            "--scope",
            "helm",
            "--base",
            &base.to_string(),
            "--head",
            &head.to_string(),
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .clone();
    let report = parse_single_json(&output.stdout);
    assert_eq!(report["base"], base.to_string());
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["decision"], "run_full");
    assert_eq!(report["targets"], serde_json::json!([]));
    assert_eq!(report["uncertain"], true);
    assert_eq!(report["reasons"][0]["kind"], "uncertain");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(stderr.contains("warning:"));
}

#[test]
fn explicit_head_without_base_uses_the_head_parent() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let base = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    let head = repo.commit(Some(base), &[("demo/Chart.yaml", "v2")]);

    let output = repo
        .command()
        .args(["--scope", "helm", "--head", &head.to_string(), "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report = parse_single_json(&output);
    assert_eq!(report["base"], base.to_string());
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["decision"], "run");
    assert_eq!(report["targets"], serde_json::json!(["demo"]));
}

#[test]
fn malformed_github_event_is_uncertain() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let base = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    let head = repo.commit(Some(base), &[("demo/Chart.yaml", "v2")]);
    let event = repo.event_file("{not valid json");

    let output = repo
        .command()
        .env("GITHUB_EVENT_NAME", "push")
        .env("GITHUB_EVENT_PATH", &event)
        .args(["--scope", "helm", "--github", "--json"])
        .assert()
        .success()
        .get_output()
        .clone();
    let report = parse_single_json(&output.stdout);
    assert_eq!(report["decision"], "run_full");
    assert_eq!(report["uncertain"], true);
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["base"], Value::Null);
    assert_eq!(report["reasons"][0]["kind"], "uncertain");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(stderr.contains("warning:"));
    assert!(stderr.contains("cannot parse"));
}

#[test]
fn unknown_github_event_is_uncertain() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let base = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    let head = repo.commit(Some(base), &[("demo/Chart.yaml", "v2")]);

    let output = repo
        .command()
        .env("GITHUB_EVENT_NAME", "schedule")
        .args(["--scope", "helm", "--github", "--json"])
        .assert()
        .success()
        .get_output()
        .clone();
    let report = parse_single_json(&output.stdout);
    assert_eq!(report["decision"], "run_full");
    assert_eq!(report["uncertain"], true);
    assert_eq!(report["head"], head.to_string());
    assert_eq!(report["base"], Value::Null);
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(stderr.contains("schedule"));
}

#[test]
fn clean_relative_absolute_and_default_config_paths_work() {
    let repo = Repo::new();
    repo.write_config(CONFIG);
    let base = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    let head = repo.commit(Some(base), &[("demo/Chart.yaml", "v2")]);
    repo.write_config(CONFIG);
    repo.write_file("demo/Chart.yaml", "v2");
    let base_spec = base.to_string();
    let head_spec = head.to_string();
    for config_arg in [
        None,
        Some(PathBuf::from(CONFIG_PATH)),
        Some(repo.path().join(CONFIG_PATH)),
    ] {
        let mut command = repo.raw_command();
        command.args([
            "changes", "--scope", "helm", "--base", &base_spec, "--head", &head_spec, "--json",
        ]);
        if let Some(path) = &config_arg {
            command.arg("--config").arg(path);
        }
        let output = command.assert().success().get_output().clone();
        let report = parse_single_json(&output.stdout);
        assert_eq!(report["decision"], "run");
        assert_eq!(report["targets"], serde_json::json!(["demo"]));
        assert_eq!(report["uncertain"], false);
    }
}

#[cfg(unix)]
fn assert_dot_component_config_paths_are_rejected(inside: bool) {
    use std::os::unix::fs::symlink;

    let repo = Repo::new();
    repo.write_config(CONFIG);
    let base = repo.commit(None, &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")]);
    let head = repo.commit(Some(base), &[("demo/Chart.yaml", "v2")]);
    repo.write_config(CONFIG);
    repo.write_file("demo/Chart.yaml", "v2");
    let outside = tempfile::tempdir().expect("outside tempdir");
    let target = if inside {
        repo.write_file("real/.github/changes.toml", CONFIG);
        fs::create_dir_all(repo.path().join("real/nested")).expect("create inside link target");
        repo.path().join("real/nested")
    } else {
        fs::create_dir_all(outside.path().join("dir")).expect("create outside link target");
        fs::create_dir_all(outside.path().join(".github"))
            .expect("create outside config directory");
        fs::write(outside.path().join(".github/changes.toml"), CONFIG)
            .expect("write outside config");
        outside.path().join("dir")
    };
    symlink(&target, repo.path().join("sub")).expect("create sub symlink to target");
    let base_spec = base.to_string();
    let head_spec = head.to_string();
    for config_arg in [
        PathBuf::from("sub/../.github/changes.toml"),
        repo.path().join("sub/../.github/changes.toml"),
        PathBuf::from("./.github/changes.toml"),
        PathBuf::from("sub/./.github/changes.toml"),
    ] {
        let config_display = config_arg.display();
        let output = repo
            .raw_command()
            .args([
                "changes", "--scope", "helm", "--base", &base_spec, "--head", &head_spec, "--json",
            ])
            .arg("--config")
            .arg(&config_arg)
            .assert()
            .failure()
            .get_output()
            .clone();
        assert!(
            output.stdout.is_empty(),
            "dot config path {config_display} produced stdout: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
        assert!(
            stderr.contains("invalid changes config path"),
            "dot config path {config_display} stderr: {stderr}"
        );
        assert!(
            stderr.contains("'.' or '..'"),
            "dot config path {config_display} stderr: {stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn dot_component_config_paths_through_outside_symlink_fail() {
    assert_dot_component_config_paths_are_rejected(false);
}

#[cfg(unix)]
#[test]
fn dot_component_config_paths_through_inside_symlink_fail() {
    assert_dot_component_config_paths_are_rejected(true);
}
