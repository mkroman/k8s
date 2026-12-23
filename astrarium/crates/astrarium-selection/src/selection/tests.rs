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

const CATALOG_MANIFEST: &str = r#"
[project]
name = "test"
root = "."
base_branch = "missing"

[catalog]
apps = "apps.yaml"
e2e = "e2e.yaml"

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []
"#;

const CATALOG_APPS: &str = r"
projects:
  - name: alpha
    description: Alpha project
    destinations:
      - namespace: alpha
  - name: beta
    destinations:
      - namespace: beta
  - name: monitoring
    description: Monitoring project
    destinations:
      - namespace: grafana
      - namespace: monitoring
  - name: unused
    destinations:
      - namespace: unused-ns
namespaces:
  - name: alpha
    labels:
      team: alpha
  - name: beta
  - name: grafana
  - name: monitoring
  - name: unused-ns
  - name: manual
applications:
  - name: alpha
    project: alpha
    destination:
      namespace: alpha
    source:
      path: alpha
      helm:
        valueFiles:
          - values-alpha.yaml
          - values-alpha-extra.yaml
  - name: beta
    project: beta
    destination:
      namespace: beta
    source:
      path: beta
    syncPolicy:
      automated:
        prune: true
        selfHeal: true
      syncOptions:
        - ApplyOutOfSyncOnly=true
  - name: grafana
    project: monitoring
    destination:
      namespace: grafana
    source:
      path: grafana
  - name: production-only
    project: unused
    destination:
      namespace: unused-ns
    source:
      path: production-only
    syncPolicy:
      syncOptions:
        - ServerSideApply=true
applicationSets:
  - name: instances
    project: alpha
    source:
      path: instances
    syncPolicy:
      automated:
        prune: true
        selfHeal: true
      syncOptions:
        - ApplyOutOfSyncOnly=true
    elements:
      - name: instance-a
        project: alpha
        namespace: alpha
        valueFile: values-a.yaml
      - name: instance-b
        project: beta
        namespace: beta
        valueFile: values-b.yaml
";

const CATALOG_E2E: &str = r"
helm_repositories:
  - name: quickwit
    url: https://helm.quickwit.io
  - name: vector
    url: https://helm.vector.dev
defaults:
  upgrade:
    timeoutSeconds: 600
    securityProfile: restricted
    verifyPvcRetention: true
apps:
  alpha: {}
  beta:
    requires:
      - alpha
    upgrade:
      enabled: true
      from_values:
        - values-upgrade-from.yaml
        - values-upgrade-extra.yaml
      container: beta
      data_path: /var/lib/beta
  grafana:
    requires:
      - alpha
    upgrade:
      enabled: false
      from_values:
        - values-upgrade-ignored.yaml
  instance-a: {}
  instance-b: {}
";

const CATALOG_CHART_FILES: &[(&str, &str)] = &[
    (
        "alpha/Chart.yaml",
        "apiVersion: v2\nname: alpha\nversion: 0.1.0\n",
    ),
    (
        "beta/Chart.yaml",
        "apiVersion: v2\nname: beta\nversion: 0.1.0\n",
    ),
    (
        "grafana/Chart.yaml",
        "apiVersion: v2\nname: grafana\nversion: 0.1.0\n",
    ),
    (
        "instances/Chart.yaml",
        "apiVersion: v2\nname: instances\nversion: 0.1.0\n",
    ),
];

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
        let tree = self.parent_tree(parent);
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
        self.write_commit(message, tree, parent)
    }

    fn commit_with_missing_blob(&mut self, message: &str, path: &str) -> ObjectId {
        let parent = self.commits.last().copied();
        let tree = self.parent_tree(parent);
        let mut editor = self.repository.edit_tree(tree).expect("edit tree");
        let blob = self
            .repository
            .write_object(Blob {
                data: b"projects: []\n".to_vec(),
            })
            .expect("write blob object");
        let blob_id = blob.detach();
        editor
            .upsert(path, EntryKind::Blob, blob_id)
            .expect("upsert missing blob");
        let tree = editor.write().expect("write tree").detach();
        let commit = self.write_commit(message, tree, parent);
        let hex = blob_id.to_string();
        let object_path = self
            .repository
            .path()
            .join("objects")
            .join(&hex[..2])
            .join(&hex[2..]);
        fs::remove_file(object_path).expect("remove blob object");
        commit
    }

    fn parent_tree(&self, parent: Option<ObjectId>) -> ObjectId {
        parent.map_or_else(
            || self.repository.empty_tree().id,
            |parent| {
                self.repository
                    .find_commit(parent)
                    .expect("find commit")
                    .tree_id()
                    .expect("find commit")
                    .detach()
            },
        )
    }

    fn write_commit(
        &mut self,
        message: &str,
        tree: ObjectId,
        parent: Option<ObjectId>,
    ) -> ObjectId {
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

    fn write_worktree(&self, files: &[(&str, &str)]) {
        for (path, contents) in files {
            let path = self.directory.path().join(path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent directory");
            }
            fs::write(path, contents).expect("write worktree file");
        }
    }

    fn catalog_manifest(&self) -> Manifest {
        self.catalog_manifest_from(CATALOG_MANIFEST)
    }

    fn catalog_manifest_from(&self, source: &str) -> Manifest {
        Manifest::from_toml_str(source, self.directory.path()).expect("parse catalog manifest")
    }

    fn select_catalog(&self) -> Plan {
        select::select_changes(&self.catalog_manifest(), &SelectionRequest::default())
            .expect("select catalog changes")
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

fn catalog_commit<'a>(
    fixture: &mut Fixture,
    message: &str,
    apps: &'a str,
    e2e: &'a str,
    extra: &'a [(&'a str, &'a str)],
) -> ObjectId {
    let mut files: Vec<(&str, &str)> = CATALOG_CHART_FILES.to_vec();
    files.extend_from_slice(extra);
    files.push(("apps.yaml", apps));
    files.push(("e2e.yaml", e2e));
    fixture.commit(message, &files)
}

fn write_catalog_head(fixture: &Fixture, apps: &str, e2e: &str, extra: &[(&str, &str)]) {
    fixture.write_worktree(CATALOG_CHART_FILES);
    fixture.write_worktree(extra);
    fixture.write_worktree(&[("apps.yaml", apps), ("e2e.yaml", e2e)]);
}

fn catalog_manifest_with_common() -> String {
    CATALOG_MANIFEST.replace(
        "e2e = \"e2e.yaml\"",
        "e2e = \"e2e.yaml\"\ncommon_values = \"common.yaml\"",
    )
}

fn changed_reason(paths: &[&str]) -> impl Fn(&SelectionReason) -> bool + use<> {
    let expected: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    move |reason| matches!(reason, SelectionReason::Changed(actual) if *actual == expected)
}

#[test]
fn grafana_sync_policy_change_selects_only_grafana_and_prerequisites() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_apps = CATALOG_APPS.replace(
        "  - name: grafana\n    project: monitoring\n    destination:\n      namespace: grafana\n    source:\n      path: grafana\n",
        "  - name: grafana\n    project: monitoring\n    destination:\n      namespace: grafana\n    source:\n      path: grafana\n    syncPolicy:\n      automated:\n        prune: true\n        selfHeal: true\n      syncOptions:\n        - ServerSideApply=true\n",
    );
    assert_ne!(head_apps, CATALOG_APPS);
    fixture.commit("grafana sync policy", &[("apps.yaml", &head_apps)]);
    write_catalog_head(&fixture, &head_apps, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["alpha", "grafana"]);
    assert_eq!(
        plan.apps[0].reason,
        SelectionReason::DependencyOf(AppName::new("grafana").expect("valid app name"))
    );
    assert!(changed_reason(&["apps.yaml"])(&plan.apps[1].reason));
}

#[test]
fn non_e2e_application_edit_selects_nothing() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_apps = CATALOG_APPS.replace(
        "        - ServerSideApply=true\n",
        "        - ServerSideApply=true\n        - PruneLast=true\n",
    );
    assert_ne!(head_apps, CATALOG_APPS);
    fixture.commit("production only", &[("apps.yaml", &head_apps)]);
    write_catalog_head(&fixture, &head_apps, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), Vec::<&str>::new());
}

#[test]
fn project_change_selects_referencing_apps() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_apps = CATALOG_APPS.replace(
        "    description: Monitoring project\n",
        "    description: Observability project\n",
    );
    assert_ne!(head_apps, CATALOG_APPS);
    fixture.commit("project change", &[("apps.yaml", &head_apps)]);
    write_catalog_head(&fixture, &head_apps, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["alpha", "grafana"]);
    assert_eq!(
        plan.apps[0].reason,
        SelectionReason::DependencyOf(AppName::new("grafana").expect("valid app name"))
    );
    assert!(changed_reason(&["apps.yaml"])(&plan.apps[1].reason));
}

#[test]
fn unused_project_and_namespace_changes_select_nothing() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_apps = CATALOG_APPS
        .replace(
            "  - name: unused\n    destinations:\n",
            "  - name: unused\n    description: changed unused\n    destinations:\n",
        )
        .replace(
            "  - name: manual\n",
            "  - name: manual\n    labels:\n      team: manual\n",
        )
        .replace(
            "  - name: unused-ns\n",
            "  - name: unused-ns\n    labels:\n      team: unused\n",
        );
    assert_ne!(head_apps, CATALOG_APPS);
    fixture.commit("unused changes", &[("apps.yaml", &head_apps)]);
    write_catalog_head(&fixture, &head_apps, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), Vec::<&str>::new());
}

#[test]
fn namespace_change_selects_apps_with_destination_in_project() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_apps = CATALOG_APPS.replace(
        "  - name: monitoring\n  - name: unused-ns\n",
        "  - name: monitoring\n    labels:\n      team: monitoring\n  - name: unused-ns\n",
    );
    assert_ne!(head_apps, CATALOG_APPS);
    fixture.commit("namespace change", &[("apps.yaml", &head_apps)]);
    write_catalog_head(&fixture, &head_apps, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["alpha", "grafana"]);
    assert!(changed_reason(&["apps.yaml"])(&plan.apps[1].reason));
}

#[test]
fn namespace_deletion_selects_destination_users_without_dependents() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_apps = CATALOG_APPS.replace("  - name: alpha\n    labels:\n      team: alpha\n", "");
    assert_ne!(head_apps, CATALOG_APPS);
    fixture.commit("namespace deletion", &[("apps.yaml", &head_apps)]);
    write_catalog_head(&fixture, &head_apps, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["alpha", "instance-a"]);
    assert!(
        plan.apps
            .iter()
            .all(|app| changed_reason(&["apps.yaml"])(&app.reason))
    );
}

#[test]
fn e2e_app_metadata_edit_selects_only_that_app() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_e2e = CATALOG_E2E.replace("  alpha: {}\n", "  alpha:\n    timeout_seconds: 900\n");
    assert_ne!(head_e2e, CATALOG_E2E);
    fixture.commit("alpha timeout", &[("e2e.yaml", &head_e2e)]);
    write_catalog_head(&fixture, CATALOG_APPS, &head_e2e, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["alpha"]);
    assert!(changed_reason(&["e2e.yaml"])(&plan.apps[0].reason));
}

#[test]
fn formatting_and_key_order_only_edits_select_nothing() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_apps = CATALOG_APPS.replace(
        "  - name: alpha\n    project: alpha\n    destination:\n      namespace: alpha\n    source:\n      path: alpha\n      helm:\n        valueFiles:\n          - values-alpha.yaml\n          - values-alpha-extra.yaml\n",
        "  # Reordered YAML mapping keys and comments are not semantic changes.\n  - source:\n      helm:\n        valueFiles:\n          - values-alpha.yaml\n          - values-alpha-extra.yaml\n      path: alpha\n    destination:\n      namespace: alpha\n    project: alpha\n    name: alpha\n",
    );
    let head_e2e = format!("# leading comment\n{CATALOG_E2E}# trailing comment\n");
    assert_ne!(head_apps, CATALOG_APPS);
    fixture.commit(
        "formatting",
        &[("apps.yaml", &head_apps), ("e2e.yaml", &head_e2e)],
    );
    write_catalog_head(&fixture, &head_apps, &head_e2e, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), Vec::<&str>::new());
}

#[test]
fn reordered_value_files_select_the_app() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_apps = CATALOG_APPS.replace(
        "          - values-alpha.yaml\n          - values-alpha-extra.yaml\n",
        "          - values-alpha-extra.yaml\n          - values-alpha.yaml\n",
    );
    assert_ne!(head_apps, CATALOG_APPS);
    fixture.commit("value files order", &[("apps.yaml", &head_apps)]);
    write_catalog_head(&fixture, &head_apps, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["alpha"]);
    assert!(changed_reason(&["apps.yaml"])(&plan.apps[0].reason));
}

#[test]
fn reordered_upgrade_from_values_select_the_app() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_e2e = CATALOG_E2E.replace(
        "        - values-upgrade-from.yaml\n        - values-upgrade-extra.yaml\n",
        "        - values-upgrade-extra.yaml\n        - values-upgrade-from.yaml\n",
    );
    assert_ne!(head_e2e, CATALOG_E2E);
    fixture.commit("from values order", &[("e2e.yaml", &head_e2e)]);
    write_catalog_head(&fixture, CATALOG_APPS, &head_e2e, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["alpha", "beta"]);
    assert_eq!(
        plan.apps[0].reason,
        SelectionReason::DependencyOf(AppName::new("beta").expect("valid app name"))
    );
    assert!(changed_reason(&["e2e.yaml"])(&plan.apps[1].reason));
}

#[test]
fn defaults_upgrade_change_selects_only_enabled_upgrade_apps() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_e2e = CATALOG_E2E.replace("timeoutSeconds: 600", "timeoutSeconds: 900");
    assert_ne!(head_e2e, CATALOG_E2E);
    fixture.commit("upgrade default", &[("e2e.yaml", &head_e2e)]);
    write_catalog_head(&fixture, CATALOG_APPS, &head_e2e, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["alpha", "beta"]);
    assert_eq!(
        plan.apps[0].reason,
        SelectionReason::DependencyOf(AppName::new("beta").expect("valid app name"))
    );
    assert!(changed_reason(&["e2e.yaml"])(&plan.apps[1].reason));
}

#[test]
fn helm_repository_change_selects_all_imported_apps() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_e2e = CATALOG_E2E.replace(
        "https://helm.quickwit.io",
        "https://charts.example.com/quickwit",
    );
    assert_ne!(head_e2e, CATALOG_E2E);
    fixture.commit("helm repo", &[("e2e.yaml", &head_e2e)]);
    write_catalog_head(&fixture, CATALOG_APPS, &head_e2e, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(
        names(&plan),
        vec!["alpha", "beta", "grafana", "instance-a", "instance-b"]
    );
    assert!(
        plan.apps
            .iter()
            .all(|app| changed_reason(&["e2e.yaml"])(&app.reason))
    );
}

#[test]
fn reordered_helm_repositories_select_nothing() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let reordered = CATALOG_E2E.replace(
        "helm_repositories:\n  - name: quickwit\n    url: https://helm.quickwit.io\n  - name: vector\n    url: https://helm.vector.dev\n",
        "helm_repositories:\n  - name: vector\n    url: https://helm.vector.dev\n  - name: quickwit\n    url: https://helm.quickwit.io\n",
    );
    assert_ne!(reordered, CATALOG_E2E);
    fixture.commit("repo order", &[("e2e.yaml", &reordered)]);
    write_catalog_head(&fixture, CATALOG_APPS, &reordered, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), Vec::<&str>::new());
}

#[test]
fn application_set_element_and_set_changes_select_imported_elements() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let element_apps = CATALOG_APPS.replace(
        "        valueFile: values-b.yaml\n",
        "        valueFile: values-b-v2.yaml\n",
    );
    assert_ne!(element_apps, CATALOG_APPS);
    fixture.commit("element value file", &[("apps.yaml", &element_apps)]);
    write_catalog_head(&fixture, &element_apps, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["instance-b"]);
    assert!(changed_reason(&["apps.yaml"])(&plan.apps[0].reason));

    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let set_apps = CATALOG_APPS.replace(
        "    source:\n      path: instances\n    syncPolicy:\n      automated:\n        prune: true\n        selfHeal: true\n      syncOptions:\n        - ApplyOutOfSyncOnly=true\n",
        "    source:\n      path: instances\n    syncPolicy:\n      automated:\n        prune: true\n        selfHeal: true\n      syncOptions:\n        - ApplyOutOfSyncOnly=true\n        - ServerSideApply=true\n",
    );
    assert_ne!(set_apps, CATALOG_APPS);
    fixture.commit("set sync policy", &[("apps.yaml", &set_apps)]);
    write_catalog_head(&fixture, &set_apps, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["instance-a", "instance-b"]);
    assert!(
        plan.apps
            .iter()
            .all(|app| changed_reason(&["apps.yaml"])(&app.reason))
    );
}

#[test]
fn missing_head_catalog_files_fail_open_to_all_imported_apps() {
    for removed in ["apps.yaml", "e2e.yaml"] {
        let mut fixture = Fixture::new();
        catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
        fixture.commit_with_removals("remove catalog file", &[], &[removed]);
        write_catalog_head(&fixture, CATALOG_APPS, CATALOG_E2E, &[]);

        let plan = fixture.select_catalog();
        assert_eq!(
            names(&plan),
            vec!["alpha", "beta", "grafana", "instance-a", "instance-b"],
            "removed {removed}"
        );
        let reason = changed_reason(&[removed]);
        assert!(
            plan.apps.iter().all(|app| reason(&app.reason)),
            "removed {removed}"
        );
    }
}

#[test]
fn unreadable_head_catalog_blob_fails_open_to_all_imported_apps() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    fixture.commit_with_missing_blob("missing blob", "apps.yaml");
    write_catalog_head(&fixture, CATALOG_APPS, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(
        names(&plan),
        vec!["alpha", "beta", "grafana", "instance-a", "instance-b"]
    );
    let reason = changed_reason(&["apps.yaml"]);
    assert!(plan.apps.iter().all(|app| reason(&app.reason)));
}

#[test]
fn catalog_selection_reads_git_blobs_not_the_working_tree() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_e2e = CATALOG_E2E.replace("  alpha: {}\n", "  alpha:\n    timeout_seconds: 900\n");
    assert_ne!(head_e2e, CATALOG_E2E);
    fixture.commit("alpha timeout", &[("e2e.yaml", &head_e2e)]);

    // The worktree changes a different app than the head blob. Selection must
    // snapshot the head blob and select alpha, not the worktree's grafana.
    let worktree_e2e =
        CATALOG_E2E.replace("  grafana:\n", "  grafana:\n    timeout_seconds: 777\n");
    assert_ne!(worktree_e2e, CATALOG_E2E);
    write_catalog_head(&fixture, CATALOG_APPS, &worktree_e2e, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["alpha"]);
    assert!(changed_reason(&["e2e.yaml"])(&plan.apps[0].reason));
}

#[test]
fn e2e_metadata_field_changes_select_only_the_changed_app() {
    let stale_base = CATALOG_E2E.replace(
        "  alpha: {}\n",
        "  alpha:\n    stale_probe_resources:\n      namespace: alpha\n      resource_names:\n        - daemonset/alpha-probe\n      pod_label_selectors:\n        - e2e.example/alpha\n",
    );
    assert_ne!(stale_base, CATALOG_E2E);
    let cases: Vec<(&str, String, String, &str)> = vec![
        (
            "requires",
            CATALOG_E2E.to_owned(),
            CATALOG_E2E.replace("  beta:\n    requires:\n      - alpha\n", "  beta:\n"),
            "beta",
        ),
        (
            "resources",
            CATALOG_E2E.to_owned(),
            CATALOG_E2E.replace(
                "  alpha: {}\n",
                "  alpha:\n    resources:\n      - apiVersion: apps/v1\n        kind: Deployment\n        namespace: alpha\n        name: alpha\n",
            ),
            "alpha",
        ),
        (
            "prometheus_targets",
            CATALOG_E2E.to_owned(),
            CATALOG_E2E.replace(
                "  alpha: {}\n",
                "  alpha:\n    prometheus_targets:\n      namespace: alpha\n      service: alpha\n      port: 9090\n      jobs:\n        - alpha\n",
            ),
            "alpha",
        ),
        (
            "stale_probe_resources namespace",
            stale_base.clone(),
            stale_base.replace("      namespace: alpha\n", "      namespace: beta\n"),
            "alpha",
        ),
        (
            "stale_probe_resources resource_names",
            stale_base.clone(),
            stale_base.replace(
                "        - daemonset/alpha-probe\n",
                "        - daemonset/alpha-probe-v2\n",
            ),
            "alpha",
        ),
        (
            "stale_probe_resources pod_label_selectors",
            stale_base.clone(),
            stale_base.replace("        - e2e.example/alpha\n", "        - e2e.example/alpha-v2\n"),
            "alpha",
        ),
        (
            "requires_fresh_image",
            CATALOG_E2E.to_owned(),
            CATALOG_E2E.replace(
                "  alpha: {}\n",
                "  alpha:\n    requires_fresh_image: true\n",
            ),
            "alpha",
        ),
        (
            "requires_containerd_config",
            CATALOG_E2E.to_owned(),
            CATALOG_E2E.replace(
                "  alpha: {}\n",
                "  alpha:\n    requires_containerd_config: true\n",
            ),
            "alpha",
        ),
    ];

    for (field, base_e2e, head_e2e, expected_app) in cases {
        assert_ne!(base_e2e, head_e2e, "{field}");
        let mut fixture = Fixture::new();
        catalog_commit(&mut fixture, "initial", CATALOG_APPS, &base_e2e, &[]);
        fixture.commit("change e2e metadata", &[("e2e.yaml", &head_e2e)]);
        write_catalog_head(&fixture, CATALOG_APPS, &head_e2e, &[]);

        let plan = fixture.select_catalog();
        assert_eq!(names(&plan), vec![expected_app], "{field}");
        let reason = changed_reason(&["e2e.yaml"]);
        assert!(reason(&plan.apps[0].reason), "{field}");
    }
}

#[test]
fn malformed_old_catalog_fails_open_to_all_imported_apps() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "malformed", "projects: [\n", CATALOG_E2E, &[]);
    fixture.commit("fix", &[("apps.yaml", CATALOG_APPS)]);
    write_catalog_head(&fixture, CATALOG_APPS, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(
        names(&plan),
        vec!["alpha", "beta", "grafana", "instance-a", "instance-b"]
    );
    assert!(
        plan.apps
            .iter()
            .all(|app| changed_reason(&["apps.yaml"])(&app.reason))
    );
}

#[test]
fn missing_old_catalog_files_are_an_empty_snapshot() {
    let mut fixture = Fixture::new();
    fixture.commit("initial charts", CATALOG_CHART_FILES);
    fixture.commit(
        "add catalogs",
        &[("apps.yaml", CATALOG_APPS), ("e2e.yaml", CATALOG_E2E)],
    );
    write_catalog_head(&fixture, CATALOG_APPS, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(
        names(&plan),
        vec!["alpha", "beta", "grafana", "instance-a", "instance-b"]
    );
    assert!(
        plan.apps
            .iter()
            .all(|app| changed_reason(&["apps.yaml", "e2e.yaml"])(&app.reason))
    );
}

#[test]
fn catalog_manifest_explicit_shared_paths_select_every_app() {
    let mut fixture = Fixture::new();
    catalog_commit(
        &mut fixture,
        "initial",
        CATALOG_APPS,
        CATALOG_E2E,
        &[("shared/kind.yaml", "kind-v1")],
    );
    fixture.commit("shared", &[("shared/kind.yaml", "kind-v2")]);
    write_catalog_head(
        &fixture,
        CATALOG_APPS,
        CATALOG_E2E,
        &[("shared/kind.yaml", "kind-v2")],
    );

    let source = CATALOG_MANIFEST.replace(
        "root = \".\"",
        "root = \".\"\nshared_paths = [\"shared/**\"]",
    );
    let manifest = fixture.catalog_manifest_from(&source);
    let plan = select::select_changes(&manifest, &SelectionRequest::default())
        .expect("select catalog changes");
    assert_eq!(
        names(&plan),
        vec!["alpha", "beta", "grafana", "instance-a", "instance-b"]
    );
    assert!(plan.apps.iter().all(|app| matches!(
        app.reason,
        SelectionReason::SharedChanged(ref paths) if paths == &[PathBuf::from("shared")]
    )));
}

#[test]
fn semantic_common_values_change_selects_helm_users() {
    let common_v1 = "global:\n  e2e:\n    pullImage: old\n    retries: 2\n";
    let common_v2 = "global:\n  e2e:\n    pullImage: new\n    retries: 2\n";
    let mut fixture = Fixture::new();
    catalog_commit(
        &mut fixture,
        "initial",
        CATALOG_APPS,
        CATALOG_E2E,
        &[("common.yaml", common_v1)],
    );
    fixture.commit("common values", &[("common.yaml", common_v2)]);
    write_catalog_head(
        &fixture,
        CATALOG_APPS,
        CATALOG_E2E,
        &[("common.yaml", common_v2)],
    );

    let manifest = fixture.catalog_manifest_from(&catalog_manifest_with_common());
    let plan = select::select_changes(&manifest, &SelectionRequest::default())
        .expect("select catalog changes");
    assert_eq!(
        names(&plan),
        vec!["alpha", "beta", "grafana", "instance-a", "instance-b"]
    );
    assert!(
        plan.apps
            .iter()
            .all(|app| changed_reason(&["common.yaml"])(&app.reason))
    );
}

#[test]
fn formatting_only_common_values_change_selects_nothing() {
    let common_v1 = "global:\n  e2e:\n    pullImage: old\n    retries: 2\n";
    let formatted = "# comments and mapping key order are not semantic\nglobal:\n  e2e:\n    retries: 2\n    pullImage: old\n";
    let mut fixture = Fixture::new();
    catalog_commit(
        &mut fixture,
        "initial",
        CATALOG_APPS,
        CATALOG_E2E,
        &[("common.yaml", common_v1)],
    );
    fixture.commit("format common", &[("common.yaml", formatted)]);
    write_catalog_head(
        &fixture,
        CATALOG_APPS,
        CATALOG_E2E,
        &[("common.yaml", formatted)],
    );

    let manifest = fixture.catalog_manifest_from(&catalog_manifest_with_common());
    let plan = select::select_changes(&manifest, &SelectionRequest::default())
        .expect("select catalog changes");
    assert_eq!(names(&plan), Vec::<&str>::new());
}

#[test]
fn application_rename_selects_new_head_app_and_deletion_selects_nothing() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let renamed_apps = CATALOG_APPS.replace(
        "      - name: instance-a\n",
        "      - name: instance-renamed\n",
    );
    let renamed_e2e = CATALOG_E2E.replace("  instance-a: {}\n", "  instance-renamed: {}\n");
    assert_ne!(renamed_apps, CATALOG_APPS);
    assert_ne!(renamed_e2e, CATALOG_E2E);
    fixture.commit(
        "rename",
        &[("apps.yaml", &renamed_apps), ("e2e.yaml", &renamed_e2e)],
    );
    write_catalog_head(&fixture, &renamed_apps, &renamed_e2e, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["instance-renamed"]);
    assert!(changed_reason(&["apps.yaml", "e2e.yaml"])(
        &plan.apps[0].reason
    ));

    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let deleted_e2e = CATALOG_E2E.replace("  instance-b: {}\n", "");
    assert_ne!(deleted_e2e, CATALOG_E2E);
    fixture.commit("delete e2e app", &[("e2e.yaml", &deleted_e2e)]);
    write_catalog_head(&fixture, CATALOG_APPS, &deleted_e2e, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), Vec::<&str>::new());
}

#[test]
fn root_commit_catalog_selection_uses_an_empty_old_snapshot() {
    let mut fixture = Fixture::new();
    fixture.commit(
        "root catalogs",
        &[("apps.yaml", CATALOG_APPS), ("e2e.yaml", CATALOG_E2E)],
    );
    write_catalog_head(&fixture, CATALOG_APPS, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(plan.base, None);
    assert_eq!(
        names(&plan),
        vec!["alpha", "beta", "grafana", "instance-a", "instance-b"]
    );
    assert!(
        plan.apps
            .iter()
            .all(|app| changed_reason(&["apps.yaml", "e2e.yaml"])(&app.reason))
    );
}

#[test]
fn project_rename_with_updated_app_selects_head_app() {
    let mut fixture = Fixture::new();
    catalog_commit(&mut fixture, "initial", CATALOG_APPS, CATALOG_E2E, &[]);
    let head_apps = CATALOG_APPS
        .replace(
            "  - name: monitoring\n    description: Monitoring project\n",
            "  - name: observability\n    description: Monitoring project\n",
        )
        .replace(
            "  - name: grafana\n    project: monitoring\n",
            "  - name: grafana\n    project: observability\n",
        );
    assert_ne!(head_apps, CATALOG_APPS);
    fixture.commit("project rename", &[("apps.yaml", &head_apps)]);
    write_catalog_head(&fixture, &head_apps, CATALOG_E2E, &[]);

    let plan = fixture.select_catalog();
    assert_eq!(names(&plan), vec!["alpha", "grafana"]);
    assert_eq!(
        plan.apps[0].reason,
        SelectionReason::DependencyOf(AppName::new("grafana").expect("valid app name"))
    );
    assert!(changed_reason(&["apps.yaml"])(&plan.apps[1].reason));
}

#[test]
fn common_values_change_selects_only_helm_consumers() {
    let common_v1 = "global:\n  e2e:\n    pullImage: old\n";
    let common_v2 = "global:\n  e2e:\n    pullImage: new\n";
    let apps_catalog = CATALOG_APPS.replace(
        "  - name: production-only\n",
        "  - name: kube\n    project: alpha\n    destination:\n      namespace: alpha\n    source:\n      path: kustomize\n  - name: production-only\n",
    );
    let e2e_catalog = CATALOG_E2E.replace("  instance-b: {}\n", "  instance-b: {}\n  kube: {}\n");
    assert_ne!(apps_catalog, CATALOG_APPS);
    assert_ne!(e2e_catalog, CATALOG_E2E);

    let mut fixture = Fixture::new();
    catalog_commit(
        &mut fixture,
        "initial",
        &apps_catalog,
        &e2e_catalog,
        &[
            ("common.yaml", common_v1),
            ("kustomize/kustomization.yaml", "resources: []\n"),
        ],
    );
    fixture.commit("common values", &[("common.yaml", common_v2)]);
    write_catalog_head(
        &fixture,
        &apps_catalog,
        &e2e_catalog,
        &[
            ("common.yaml", common_v2),
            ("kustomize/kustomization.yaml", "resources: []\n"),
        ],
    );

    let manifest = fixture.catalog_manifest_from(&catalog_manifest_with_common());
    assert_eq!(
        manifest.app("kube").expect("kube").renderer,
        astrarium_suite::manifest::RendererKind::Kustomize
    );
    let plan = select::select_changes(&manifest, &SelectionRequest::default())
        .expect("select catalog changes");
    assert_eq!(
        names(&plan),
        vec!["alpha", "beta", "grafana", "instance-a", "instance-b"]
    );
    assert!(
        plan.apps
            .iter()
            .all(|app| changed_reason(&["common.yaml"])(&app.reason))
    );
}
