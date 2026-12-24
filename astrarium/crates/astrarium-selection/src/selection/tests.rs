//! Fixture-backed tests for change selection.

use std::fs;
use std::path::PathBuf;

use astrarium_suite::AppName;
use astrarium_suite::Revision;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan::{
    Plan, PlanError, PreviousRunStatus, SelectionReason, SelectionRequest,
};
use gix::ObjectId;
use gix::Repository;
use gix::actor::SignatureRef;
use gix::bstr::BStr;
use gix::objs::Blob;
use gix::objs::tree::EntryKind;
use gix::refs::FullName;
use gix::refs::transaction::{PreviousValue, RefEdit};
use tempfile::TempDir;

use super::SelectionError;
use super::select;

const MANIFEST: &str = r#"
[project]
name = "test"
root = "."
base_branch = "missing"
shared_paths = ["shared", "astrarium"]

[[projects]]
name = "alpha"
source_repositories = ["*"]
destinations = [{ namespace = "alpha" }]

[[namespaces]]
name = "alpha"

[[apps]]
name = "alpha"
namespace = "alpha"
project = "alpha"
source = "alpha"

[[apps]]
name = "beta"
namespace = "alpha"
project = "alpha"
source = "beta"
values = ["values-kind.yaml"]
common_values = "common/values.yaml"
requires = ["alpha"]

[[apps]]
name = "gamma"
namespace = "alpha"
project = "alpha"
source = "gamma"
watch = ["gamma-watch"]
requires = ["beta"]

[[apps]]
name = "delta"
namespace = "alpha"
project = "alpha"
source = "delta"

[[apps]]
name = "vector-a"
namespace = "alpha"
project = "alpha"
source = "vector"
values = ["values-a.yaml"]

[[apps]]
name = "vector-b"
namespace = "alpha"
project = "alpha"
source = "vector"
values = ["values-b.yaml"]
"#;

struct Fixture {
    directory: TempDir,
    repository: Repository,
    commits: Vec<ObjectId>,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("create temporary directory");
        let repository = gix::init(directory.path()).expect("initialize Git repository");
        Self {
            directory,
            repository,
            commits: Vec::new(),
        }
    }

    fn commit(&mut self, message: &str, files: &[(&str, &str)]) -> ObjectId {
        self.commit_with_removals(message, files, &[])
    }

    fn commit_with_removals(
        &mut self,
        message: &str,
        files: &[(&str, &str)],
        removals: &[&str],
    ) -> ObjectId {
        let parent = self.commits.last().copied();
        let tree = match parent {
            Some(parent) => self
                .repository
                .find_commit(parent)
                .expect("find commit")
                .tree_id()
                .expect("find commit")
                .detach(),
            None => self.repository.empty_tree().id,
        };
        let mut editor = self.repository.edit_tree(tree).expect("edit tree");
        for path in removals {
            editor.remove(*path).expect("remove path from tree");
        }
        for (path, contents) in files {
            let blob = self
                .repository
                .write_object(Blob {
                    data: contents.as_bytes().to_vec(),
                })
                .expect("write blob object");
            editor
                .upsert(*path, EntryKind::Blob, blob.detach())
                .expect("upsert tree entry");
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
            .new_commit_as(signature, signature, message, tree, parent)
            .expect("create commit");
        let id = commit.id;
        self.update_reference("refs/heads/main", id, &format!("commit {message}"));
        self.commits.push(id);
        id
    }

    fn update_reference(&self, name: &str, id: ObjectId, message: &str) {
        let reference: FullName = name.try_into().expect("valid reference name");
        let edit = RefEdit::update(reference, id, PreviousValue::Any, message.to_owned());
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

    fn reference(&self, name: &str, id: ObjectId) {
        self.update_reference(name, id, "test reference");
    }

    fn manifest(&self) -> Manifest {
        Manifest::from_toml_str(MANIFEST, self.directory.path()).expect("parse manifest")
    }

    fn select(&self, request: &SelectionRequest) -> Plan {
        select::select_changes(&self.manifest(), request).expect("select changes")
    }

    fn previous(&self, head_sha: ObjectId, apps: &str) -> PathBuf {
        self.previous_sha(&head_sha.to_string(), apps)
    }

    fn previous_sha(&self, head_sha: &str, apps: &str) -> PathBuf {
        let path = self.directory.path().join("previous.json");
        fs::write(
            &path,
            format!(r#"{{"head_sha": "{head_sha}", "apps": {{{apps}}}}}"#),
        )
        .expect("write previous results");
        path
    }
}

fn names(plan: &Plan) -> Vec<&str> {
    plan.names()
}

#[test]
fn selects_the_changed_app_and_its_prerequisites() {
    let mut fixture = Fixture::new();
    fixture.commit(
        "initial",
        &[
            ("alpha/Chart.yaml", "alpha"),
            ("beta/Chart.yaml", "beta"),
            ("gamma/Chart.yaml", "gamma"),
            ("delta/Chart.yaml", "delta"),
            ("vector/values-a.yaml", "a"),
            ("vector/values-b.yaml", "b"),
        ],
    );
    fixture.commit("change gamma", &[("gamma/Chart.yaml", "gamma-v2")]);

    let manifest = fixture.manifest();
    let plan =
        select::select_changes(&manifest, &SelectionRequest::default()).expect("select changes");
    assert_eq!(names(&plan), vec!["alpha", "beta", "gamma"]);
    assert!(matches!(
        plan.apps[2].reason,
        SelectionReason::Changed(ref paths) if paths == &[PathBuf::from("gamma/Chart.yaml")]
    ));
    assert_eq!(
        plan.apps[0].reason,
        SelectionReason::DependencyOf(AppName::new("beta").expect("valid app name"))
    );
    assert_eq!(plan.apps[0].wave, 0);
    assert_eq!(plan.apps[1].wave, -10);
    assert_eq!(plan.apps[2].wave, -20);
}

#[test]
fn explicit_base_uses_the_merge_base() {
    let mut fixture = Fixture::new();
    let first = fixture.commit("initial", &[("alpha/Chart.yaml", "alpha")]);
    let second = fixture.commit("second", &[("beta/Chart.yaml", "beta")]);
    fixture.commit("third", &[("gamma/Chart.yaml", "gamma")]);

    let request = SelectionRequest {
        base: Some(Revision::new(second.to_string()).expect("valid revision")),
        ..SelectionRequest::default()
    };
    let plan = fixture.select(&request);
    assert_eq!(
        plan.base,
        Some(Revision::new(second.to_string()).expect("valid revision"))
    );
    assert_eq!(names(&plan), vec!["alpha", "beta", "gamma"]);
    assert_ne!(
        plan.base,
        Some(Revision::new(first.to_string()).expect("valid revision"))
    );
}

#[test]
fn previous_head_is_used_when_it_is_an_ancestor() {
    let mut fixture = Fixture::new();
    let first = fixture.commit("initial", &[("alpha/Chart.yaml", "alpha")]);
    fixture.commit("second", &[("beta/Chart.yaml", "beta")]);
    fixture.commit("third", &[("gamma/Chart.yaml", "gamma")]);

    let request = SelectionRequest {
        previous_results: Some(fixture.previous(first, r#""delta": "failure""#)),
        ..SelectionRequest::default()
    };
    let plan = fixture.select(&request);
    assert_eq!(
        plan.base,
        Some(Revision::new(first.to_string()).expect("valid revision"))
    );
    assert_eq!(names(&plan), vec!["alpha", "beta", "gamma", "delta"]);
    assert_eq!(
        plan.apps[3].reason,
        SelectionReason::PreviousRun(PreviousRunStatus::Failure)
    );
}

#[test]
fn previous_success_is_not_selected_without_a_change() {
    let mut fixture = Fixture::new();
    let first = fixture.commit("initial", &[("alpha/Chart.yaml", "alpha")]);
    fixture.commit("second", &[("beta/Chart.yaml", "beta")]);

    let request = SelectionRequest {
        previous_results: Some(fixture.previous(
            first,
            r#""alpha": "success", "delta": "success", "vector-a": "cancelled""#,
        )),
        ..SelectionRequest::default()
    };
    let plan = fixture.select(&request);
    assert_eq!(names(&plan), vec!["alpha", "beta", "vector-a"]);
    assert!(matches!(
        plan.apps[2].reason,
        SelectionReason::PreviousRun(PreviousRunStatus::Cancelled)
    ));
}

#[test]
fn force_push_falls_back_to_the_head_parent() {
    let mut fixture = Fixture::new();
    let first = fixture.commit("initial", &[("alpha/Chart.yaml", "alpha")]);
    fixture.commit("second", &[("beta/Chart.yaml", "beta")]);
    let third = fixture.commit("third", &[("gamma/Chart.yaml", "gamma")]);

    // The previous run was on a force-pushed history that is not an
    // ancestor of the requested head.
    let request = SelectionRequest {
        head: Some(Revision::new(fixture.commits[1].to_string()).expect("valid revision")),
        previous_results: Some(fixture.previous(third, r#""alpha": "failure""#)),
        ..SelectionRequest::default()
    };
    let plan = fixture.select(&request);
    assert_eq!(
        plan.base,
        Some(Revision::new(first.to_string()).expect("valid revision"))
    );
    assert_eq!(names(&plan), vec!["alpha", "beta"]);
    assert!(matches!(
        plan.apps[1].reason,
        SelectionReason::Changed(ref paths) if paths == &[PathBuf::from("beta/Chart.yaml")]
    ));
}

#[test]
fn base_branch_prefers_the_remote_reference() {
    let mut fixture = Fixture::new();
    let first = fixture.commit("initial", &[("alpha/Chart.yaml", "alpha")]);
    fixture.commit("second", &[("beta/Chart.yaml", "beta")]);
    fixture.commit("third", &[("gamma/Chart.yaml", "gamma")]);
    fixture.reference("refs/remotes/origin/main", first);

    let mut manifest = fixture.manifest();
    manifest.project.base_branch = "main".to_owned();
    let plan =
        select::select_changes(&manifest, &SelectionRequest::default()).expect("select changes");
    assert_eq!(
        plan.base,
        Some(Revision::new(first.to_string()).expect("valid revision"))
    );
    assert_eq!(names(&plan), vec!["alpha", "beta", "gamma"]);
}

#[test]
fn root_commit_diffs_against_an_empty_tree() {
    let mut fixture = Fixture::new();
    fixture.commit(
        "initial",
        &[
            ("alpha/Chart.yaml", "alpha"),
            ("beta/Chart.yaml", "beta"),
            ("gamma/Chart.yaml", "gamma"),
            ("delta/Chart.yaml", "delta"),
            ("vector/values-a.yaml", "a"),
            ("vector/values-b.yaml", "b"),
        ],
    );
    let plan = fixture.select(&SelectionRequest::default());
    assert_eq!(plan.base, None);
    assert_eq!(
        names(&plan),
        vec!["alpha", "beta", "gamma", "delta", "vector-a", "vector-b"]
    );
}

#[test]
fn shared_paths_select_every_app() {
    let mut fixture = Fixture::new();
    fixture.commit("initial", &[("alpha/Chart.yaml", "alpha")]);
    fixture.commit("shared", &[("shared/kind.yaml", "kind")]);

    let plan = fixture.select(&SelectionRequest::default());
    assert_eq!(
        names(&plan),
        vec!["alpha", "beta", "gamma", "delta", "vector-a", "vector-b"]
    );
    assert!(plan.apps.iter().all(|app| matches!(
        app.reason,
        SelectionReason::SharedChanged(ref paths) if paths == &[PathBuf::from("shared")]
    )));
}

#[test]
fn shared_paths_accept_prefix_notation() {
    let mut fixture = Fixture::new();
    fixture.commit("initial", &[("alpha/Chart.yaml", "alpha")]);
    fixture.commit("shared", &[("shared/kind.yaml", "kind")]);
    let source = MANIFEST.replace("\"shared\"", "\"shared/**\"");
    let manifest =
        Manifest::from_toml_str(&source, fixture.directory.path()).expect("parse manifest");
    let plan =
        select::select_changes(&manifest, &SelectionRequest::default()).expect("select changes");
    assert_eq!(plan.apps.len(), 6);
    assert!(matches!(
        plan.apps[0].reason,
        SelectionReason::SharedChanged(ref paths) if paths == &[PathBuf::from("shared")]
    ));
}

#[test]
fn unrelated_changes_select_nothing() {
    let mut fixture = Fixture::new();
    fixture.commit("initial", &[("alpha/Chart.yaml", "alpha")]);
    fixture.commit("unrelated", &[("README.md", "hello")]);

    let plan = fixture.select(&SelectionRequest::default());
    assert_eq!(plan.apps.len(), 0);
    assert!(!plan.has_apps());
}

#[test]
fn a_listed_values_file_is_more_specific_than_the_shared_chart() {
    let mut fixture = Fixture::new();
    fixture.commit(
        "initial",
        &[
            ("vector/Chart.yaml", "chart"),
            ("vector/values-a.yaml", "a"),
            ("vector/values-b.yaml", "b"),
        ],
    );
    fixture.commit("change a", &[("vector/values-a.yaml", "a-v2")]);
    let plan = fixture.select(&SelectionRequest::default());
    assert_eq!(names(&plan), vec!["vector-a"]);
}

#[test]
fn watch_paths_are_selected() {
    let mut fixture = Fixture::new();
    fixture.commit(
        "initial",
        &[
            ("gamma/Chart.yaml", "gamma"),
            ("gamma-watch/kustomization.yaml", "watch"),
        ],
    );
    fixture.commit(
        "change watch",
        &[("gamma-watch/kustomization.yaml", "watch-v2")],
    );
    let plan = fixture.select(&SelectionRequest::default());
    assert_eq!(names(&plan), vec!["alpha", "beta", "gamma"]);
    assert!(matches!(
        plan.apps[2].reason,
        SelectionReason::Changed(ref paths)
            if paths == &[PathBuf::from("gamma-watch/kustomization.yaml")]
    ));
}

#[test]
fn nested_app_paths_do_not_select_the_parent() {
    let manifest_source = MANIFEST
        .replace("source = \"alpha\"", "source = \"parent\"")
        .replace("source = \"delta\"", "source = \"parent/nested\"");
    let mut fixture = Fixture::new();
    fixture.commit(
        "initial",
        &[
            ("parent/Chart.yaml", "parent"),
            ("parent/nested/Chart.yaml", "nested"),
        ],
    );
    fixture.commit("second", &[("parent/nested/Chart.yaml", "nested-v2")]);
    let manifest = Manifest::from_toml_str(&manifest_source, fixture.directory.path())
        .expect("parse manifest");
    let plan =
        select::select_changes(&manifest, &SelectionRequest::default()).expect("select changes");
    assert_eq!(names(&plan), vec!["delta"]);
}

#[test]
fn chart_local_e2e_metadata_selects_the_source_app() {
    let mut fixture = Fixture::new();
    fixture.commit(
        "initial",
        &[
            ("alpha/Chart.yaml", "alpha"),
            ("beta/Chart.yaml", "beta"),
            ("gamma/Chart.yaml", "gamma"),
            ("delta/Chart.yaml", "delta"),
            ("delta/tests/e2e.yaml", "applications:\n  delta: {}\n"),
            ("vector/values-a.yaml", "a"),
            ("vector/values-b.yaml", "b"),
            ("vector/tests/e2e.yaml", "applications:\n  vector-a: {}\n"),
        ],
    );
    fixture.commit(
        "change metadata",
        &[
            (
                "delta/tests/e2e.yaml",
                "applications:\n  delta:\n    probe: true\n",
            ),
            (
                "vector/tests/e2e.yaml",
                "applications:\n  vector-agent: {}\n",
            ),
        ],
    );
    let plan = fixture.select(&SelectionRequest::default());
    assert_eq!(names(&plan), vec!["delta", "vector-a", "vector-b"]);
    assert!(matches!(
        plan.apps[0].reason,
        SelectionReason::Changed(ref paths) if paths == &[PathBuf::from("delta/tests/e2e.yaml")]
    ));
    assert!(matches!(
        plan.apps[1].reason,
        SelectionReason::Changed(ref paths) if paths == &[PathBuf::from("vector/tests/e2e.yaml")]
    ));
}

#[test]
fn common_values_are_shared_inputs() {
    let mut fixture = Fixture::new();
    fixture.commit(
        "initial",
        &[("alpha/Chart.yaml", "alpha"), ("common/values.yaml", "a")],
    );
    fixture.commit("common", &[("common/values.yaml", "b")]);
    let plan = fixture.select(&SelectionRequest::default());
    assert_eq!(
        names(&plan),
        vec!["alpha", "beta", "gamma", "delta", "vector-a", "vector-b"]
    );
    assert!(plan.apps.iter().all(|app| matches!(
        app.reason,
        SelectionReason::SharedChanged(ref paths)
            if paths == &[PathBuf::from("common/values.yaml")]
    )));
}

#[test]
fn renames_select_both_paths() {
    let mut fixture = Fixture::new();
    fixture.commit("initial", &[("alpha/old.yaml", "same contents")]);
    fixture.commit_with_removals(
        "rename",
        &[("alpha/new.yaml", "same contents")],
        &["alpha/old.yaml"],
    );
    let plan = fixture.select(&SelectionRequest::default());
    assert_eq!(names(&plan), vec!["alpha"]);
    assert!(matches!(
        plan.apps[0].reason,
        SelectionReason::Changed(ref paths)
            if paths == &[
                PathBuf::from("alpha/new.yaml"),
                PathBuf::from("alpha/old.yaml"),
            ]
    ));
}

#[test]
fn previous_short_sha_resolves() {
    let mut fixture = Fixture::new();
    let first = fixture.commit("initial", &[("alpha/Chart.yaml", "alpha")]);
    fixture.commit("second", &[("beta/Chart.yaml", "beta")]);
    let short = &first.to_string()[..7];
    let request = SelectionRequest {
        previous_results: Some(fixture.previous_sha(short, r#""gamma": "failure""#)),
        ..SelectionRequest::default()
    };
    let plan = fixture.select(&request);
    assert_eq!(
        plan.base,
        Some(Revision::new(first.to_string()).expect("valid revision"))
    );
    assert!(names(&plan).contains(&"gamma"));
}

#[test]
fn unknown_previous_apps_fail_the_plan() {
    let mut fixture = Fixture::new();
    let first = fixture.commit("initial", &[("alpha/Chart.yaml", "alpha")]);
    fixture.commit("second", &[("alpha/Chart.yaml", "alpha-v2")]);
    let request = SelectionRequest {
        previous_results: Some(fixture.previous(first, r#""removed-app": "failure""#)),
        ..SelectionRequest::default()
    };
    let error = select::select_changes(&fixture.manifest(), &request)
        .expect_err("unknown previous app rejected");
    assert!(matches!(
        error,
        SelectionError::Plan(PlanError::UnknownApp(ref name)) if name == "removed-app"
    ));
}
