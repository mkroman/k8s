//! Pure and Git-backed tests for repository change scopes.
#![allow(clippy::assert_is_empty)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use astrarium_suite::Revision;
use gix::ObjectId;
use gix::Repository;
use gix::actor::SignatureRef;
use gix::bstr::BStr;
use gix::objs::Blob;
use gix::objs::tree::EntryKind;
use gix::refs::FullName;
use gix::refs::transaction::PreviousValue;
use gix::refs::transaction::RefEdit;
use tempfile::TempDir;

use super::config::{ChangesConfig, Selector};
use super::event::GitHubContext;
use super::model::{ChangeReport, Decision, Reason, RepoPath, ScopeName, Target};
use super::scope::{Discovery, evaluate as evaluate_scope};
use super::{ChangesRequest, evaluate_blocking_with_context};

const CONFIG: &str = r#"
schema_version = 1

[scopes.helm]
selector = "charts"
full_on = ["apps/values.yaml"]

[scopes.kustomize]
selector = "kustomizations"
full_on = ["shared/kustomize.txt"]

[scopes.yaml]
selector = "paths"
include = ["**/*.yaml", "**/*.yml"]
exclude = ["**/templates/**"]

[scopes.full]
selector = "paths"
include = ["src/**"]
full_on = ["shared/full.txt"]
"#;

const CONFIG_PATH: &str = ".github/changes.toml";

struct Fixture {
    directory: TempDir,
    repository: Repository,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("create temporary directory");
        let repository = gix::init(directory.path()).expect("initialize Git repository");
        Self {
            directory,
            repository,
        }
    }

    fn path(&self) -> &Path {
        self.directory.path()
    }

    fn write_file(&self, relative: &str, contents: &str) {
        let path = self.path().join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directories");
        }
        fs::write(path, contents).expect("write working tree file");
    }

    fn commit(
        &self,
        tree_parent: Option<ObjectId>,
        files: &[(&str, &str)],
        removals: &[&str],
        parents: &[ObjectId],
    ) -> ObjectId {
        self.commit_with_links(tree_parent, files, &[], removals, parents)
    }

    fn commit_with_links(
        &self,
        tree_parent: Option<ObjectId>,
        files: &[(&str, &str)],
        links: &[(&str, &str)],
        removals: &[&str],
        parents: &[ObjectId],
    ) -> ObjectId {
        self.commit_with_entries(tree_parent, files, links, &[], removals, parents)
    }

    fn commit_with_entries(
        &self,
        tree_parent: Option<ObjectId>,
        files: &[(&str, &str)],
        links: &[(&str, &str)],
        gitlinks: &[(&str, ObjectId)],
        removals: &[&str],
        parents: &[ObjectId],
    ) -> ObjectId {
        let tree = tree_parent.map_or_else(
            || self.repository.empty_tree().id,
            |parent| {
                self.repository
                    .find_commit(parent)
                    .expect("find parent commit")
                    .tree_id()
                    .expect("parent tree")
                    .detach()
            },
        );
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
                .expect("write blob");
            editor
                .upsert(*path, EntryKind::Blob, blob.detach())
                .expect("upsert tree entry");
        }
        for (path, target) in links {
            let blob = self
                .repository
                .write_object(Blob {
                    data: target.as_bytes().to_vec(),
                })
                .expect("write link blob");
            editor
                .upsert(*path, EntryKind::Link, blob.detach())
                .expect("upsert link entry");
        }
        for (path, target) in gitlinks {
            editor
                .upsert(*path, EntryKind::Commit, *target)
                .expect("upsert gitlink entry");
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
            .expect("create commit");
        commit.id
    }

    fn commit_on_main(
        &self,
        parent: Option<ObjectId>,
        files: &[(&str, &str)],
        removals: &[&str],
    ) -> ObjectId {
        let parents: Vec<ObjectId> = parent.into_iter().collect();
        let id = self.commit(parent, files, removals, &parents);
        self.set_ref("refs/heads/main", id);
        id
    }

    fn merge_on_main(
        &self,
        first_parent: ObjectId,
        second_parent: ObjectId,
        files: &[(&str, &str)],
        removals: &[&str],
    ) -> ObjectId {
        let id = self.commit(
            Some(first_parent),
            files,
            removals,
            &[first_parent, second_parent],
        );
        self.set_ref("refs/heads/main", id);
        id
    }

    fn set_ref(&self, name: &str, id: ObjectId) {
        let reference: FullName = name.try_into().expect("valid reference name");
        let edit = RefEdit::update(
            reference,
            id,
            PreviousValue::Any,
            "test reference".to_owned(),
        );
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

    fn event_file(&self, contents: &str) -> PathBuf {
        let path = self.path().join("event.json");
        fs::write(&path, contents).expect("write event file");
        path
    }
}

fn config() -> ChangesConfig {
    ChangesConfig::parse(CONFIG).expect("parse test config")
}

fn scope_request(scope: &str, fixture: &Fixture) -> ChangesRequest {
    fixture.write_file(CONFIG_PATH, CONFIG);
    ChangesRequest {
        scope: ScopeName::new(scope).expect("scope name"),
        config_path: fixture.path().join(CONFIG_PATH),
        base: None,
        head: None,
        github: false,
        all: false,
    }
}

fn evaluate_fixture(
    fixture: &Fixture,
    request: &ChangesRequest,
    github: &GitHubContext,
) -> ChangeReport {
    evaluate_blocking_with_context(&config(), request, github, Some(fixture.path()))
        .expect("evaluate changes")
}

fn evaluate_local(fixture: &Fixture, request: &ChangesRequest) -> ChangeReport {
    evaluate_fixture(fixture, request, &GitHubContext::default())
}

fn assert_invariants(report: &ChangeReport) {
    assert_eq!(report.schema_version, super::REPORT_SCHEMA_VERSION);
    match report.decision {
        Decision::Skip => {
            assert!(report.targets.is_empty());
            assert!(report.reasons.is_empty());
            assert!(!report.uncertain);
        }
        Decision::Run => {
            assert!(!report.targets.is_empty());
            assert!(
                report
                    .targets
                    .iter()
                    .map(Target::as_str)
                    .collect::<Vec<_>>()
                    .windows(2)
                    .all(|pair| pair[0] < pair[1]),
                "run targets must be sorted and unique: {:?}",
                report.targets
            );
            assert!(!report.uncertain);
        }
        Decision::RunFull => {
            assert!(report.targets.is_empty());
            assert!(!report.reasons.is_empty() || report.uncertain);
        }
    }
}

fn changed(paths: &[&str]) -> BTreeSet<RepoPath> {
    paths
        .iter()
        .map(|path| RepoPath::new(*path).expect("repo path"))
        .collect()
}

fn targets(paths: &[&str]) -> BTreeSet<Target> {
    paths
        .iter()
        .map(|path| Target::new(*path).expect("target"))
        .collect()
}

fn revision(id: ObjectId) -> Revision {
    Revision::new(id.to_string()).expect("revision")
}

fn reason_paths(reason: &Reason) -> Vec<&str> {
    match reason {
        Reason::Changed { paths } | Reason::FullOn { paths } | Reason::ConfigChanged { paths } => {
            paths.iter().map(RepoPath::as_str).collect()
        }
        Reason::UnitRemoved { .. } | Reason::All | Reason::Uncertain { .. } => Vec::new(),
    }
}

// Pure selector tests.

#[test]
fn paths_selector_applies_include_exclude_and_full_on() {
    let selector = Selector::Paths {
        include: vec![
            super::PathPattern::parse("**/*.yaml").expect("pattern"),
            super::PathPattern::parse("src/**").expect("pattern"),
        ],
        exclude: vec![super::PathPattern::parse("**/templates/**").expect("pattern")],
    };
    let full_on = vec![super::PathPattern::parse("shared/full.txt").expect("pattern")];
    let base = Discovery::default();

    let result = evaluate_scope(
        &selector,
        &full_on,
        &changed(&["apps/a.yaml", "templates/x.yaml"]),
        &base,
        &base,
        &[],
    );
    assert_eq!(result.decision, Decision::RunFull);
    assert!(result.targets.is_empty());
    assert_eq!(result.reasons.len(), 1);
    assert_eq!(reason_paths(&result.reasons[0]), vec!["apps/a.yaml"]);

    let skipped = evaluate_scope(
        &selector,
        &full_on,
        &changed(&["templates/x.yaml"]),
        &base,
        &base,
        &[],
    );
    assert_eq!(skipped.decision, Decision::Skip);
    assert!(skipped.reasons.is_empty());

    let full = evaluate_scope(
        &selector,
        &full_on,
        &changed(&["shared/full.txt", "apps/a.yaml"]),
        &base,
        &base,
        &[],
    );
    assert_eq!(full.decision, Decision::RunFull);
    assert!(matches!(full.reasons[0], Reason::FullOn { .. }));
    assert_eq!(reason_paths(&full.reasons[0]), vec!["shared/full.txt"]);

    let source = evaluate_scope(
        &Selector::Paths {
            include: vec![super::PathPattern::parse("src/**").expect("pattern")],
            exclude: Vec::new(),
        },
        &[],
        &changed(&["src/main.rs"]),
        &base,
        &base,
        &[],
    );
    assert_eq!(source.decision, Decision::RunFull);
    assert!(matches!(source.reasons[0], Reason::Changed { .. }));
}

#[test]
fn chart_selector_selects_changed_targets_and_removed_units_force_full() {
    let selector = Selector::Charts;
    let base = Discovery {
        charts: targets(&["alpha", "beta", "old"]),
        kustomizations: BTreeSet::new(),
    };

    let changed_head = Discovery {
        charts: targets(&["alpha", "beta", "new"]),
        kustomizations: BTreeSet::new(),
    };
    let result = evaluate_scope(
        &selector,
        &[],
        &changed(&["alpha/values.yaml", "README.md"]),
        &base,
        &changed_head,
        &[],
    );
    assert_eq!(result.decision, Decision::RunFull);
    assert!(matches!(result.reasons[0], Reason::UnitRemoved { .. }));
    let ids: Vec<&str> = match &result.reasons[0] {
        Reason::UnitRemoved { units } => units.iter().map(Target::as_str).collect(),
        _ => Vec::new(),
    };
    assert_eq!(ids, vec!["old"]);

    let head = Discovery {
        charts: targets(&["alpha", "beta"]),
        kustomizations: BTreeSet::new(),
    };
    let base = Discovery {
        charts: targets(&["alpha", "beta"]),
        kustomizations: BTreeSet::new(),
    };
    let run = evaluate_scope(
        &selector,
        &[],
        &changed(&["beta/values.yaml", "alpha/templates/a.yaml", "README.md"]),
        &base,
        &head,
        &[],
    );
    assert_eq!(run.decision, Decision::Run);
    assert_eq!(
        run.targets.iter().map(Target::as_str).collect::<Vec<_>>(),
        vec!["alpha", "beta"]
    );
    assert_eq!(
        reason_paths(&run.reasons[0]),
        vec!["alpha/templates/a.yaml", "beta/values.yaml"]
    );

    let skip = evaluate_scope(&selector, &[], &changed(&["README.md"]), &base, &head, &[]);
    assert_eq!(skip.decision, Decision::Skip);
}

#[test]
fn kustomization_selector_uses_the_deepest_enclosing_root() {
    let selector = Selector::Kustomizations;
    let discovery = Discovery {
        charts: BTreeSet::new(),
        kustomizations: targets(&["monitoring", "monitoring/alertmanager"]),
    };

    let nested = evaluate_scope(
        &selector,
        &[],
        &changed(&["monitoring/alertmanager/rules.yaml"]),
        &discovery,
        &discovery,
        &[],
    );
    assert_eq!(nested.decision, Decision::Run);
    assert_eq!(
        nested
            .targets
            .iter()
            .map(Target::as_str)
            .collect::<Vec<_>>(),
        vec!["monitoring/alertmanager"]
    );

    let parent = evaluate_scope(
        &selector,
        &[],
        &changed(&[
            "monitoring/prometheus.yaml",
            "monitoring/alertmanager/rules.yaml",
        ]),
        &discovery,
        &discovery,
        &[],
    );
    assert_eq!(
        parent
            .targets
            .iter()
            .map(Target::as_str)
            .collect::<Vec<_>>(),
        vec!["monitoring", "monitoring/alertmanager"]
    );

    let removed_base = Discovery {
        charts: BTreeSet::new(),
        kustomizations: targets(&["monitoring", "removed"]),
    };
    let removed = evaluate_scope(
        &selector,
        &[],
        &changed(&["monitoring/prometheus.yaml"]),
        &removed_base,
        &discovery,
        &[],
    );
    assert_eq!(removed.decision, Decision::RunFull);
    assert!(matches!(removed.reasons[0], Reason::UnitRemoved { .. }));
    assert!(removed.targets.is_empty());
}

#[test]
fn config_change_wins_over_other_reasons() {
    let config_path = RepoPath::new(CONFIG_PATH).expect("config path");
    let selector = Selector::Charts;
    let discovery = Discovery {
        charts: targets(&["demo"]),
        kustomizations: BTreeSet::new(),
    };
    let result = evaluate_scope(
        &selector,
        &[super::PathPattern::parse("apps/values.yaml").expect("pattern")],
        &changed(&[CONFIG_PATH, "apps/values.yaml", "demo/Chart.yaml"]),
        &discovery,
        &discovery,
        &[config_path],
    );
    assert_eq!(result.decision, Decision::RunFull);
    assert!(result.targets.is_empty());
    assert_eq!(result.reasons.len(), 1);
    assert!(matches!(result.reasons[0], Reason::ConfigChanged { .. }));
    assert_eq!(reason_paths(&result.reasons[0]), vec![CONFIG_PATH]);
}

#[test]
fn repository_config_file_is_valid() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.ancestors().nth(3).expect("repository root");
    let path = root.join(".github/changes.toml");
    let config = ChangesConfig::load(&path).expect("repository changes config");
    let names = config.scope_names();
    for expected in [
        "yaml",
        "helm",
        "kustomize",
        "dashboards",
        "vendored",
        "automation-actionlint",
        "automation-shellcheck",
        "automation-renovate",
        "automation-zizmor",
        "rust-astrarium",
        "rust-revendor",
        "e2e-source",
        "e2e-smoke",
        "vector",
    ] {
        assert!(names.contains(&expected), "missing scope {expected}");
    }
}

// Git-backed tests.

#[test]
fn no_changes_skips() {
    let fixture = Fixture::new();
    let first = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let head = fixture.commit_on_main(Some(first), &[], &[]);
    let request = scope_request("helm", &fixture);
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::Skip);
    assert_eq!(report.base, Some(revision(first)));
    assert_eq!(report.head, Some(revision(head)));
    assert!(!report.uncertain);
}

#[test]
fn explicit_base_uses_the_merge_base() {
    let fixture = Fixture::new();
    let root = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let main = fixture.commit_on_main(Some(root), &[("main.txt", "main")], &[]);
    let head = fixture.commit_on_main(Some(root), &[("demo/Chart.yaml", "v2")], &[]);
    let mut request = scope_request("helm", &fixture);
    request.base = Some(revision(main));
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.base, Some(revision(root)));
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::Run);
    assert_eq!(
        report
            .targets
            .iter()
            .map(Target::as_str)
            .collect::<Vec<_>>(),
        vec!["demo"]
    );
}

#[test]
fn pull_request_merge_commit_prefers_first_parent_over_stale_event_base() {
    let fixture = Fixture::new();
    let root = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let main = fixture.commit_on_main(Some(root), &[("demo/Chart.yaml", "v2")], &[]);
    let feature = fixture.commit(None, &[("demo/feature.yaml", "feature")], &[], &[root]);
    let merged = fixture.merge_on_main(main, feature, &[("demo/feature.yaml", "feature")], &[]);
    let event = fixture.event_file(&format!(
        "{{\"pull_request\":{{\"base\":{{\"sha\":\"{root}\"}}}}}}"
    ));
    let github = GitHubContext {
        event_name: Some("pull_request".to_owned()),
        base_ref: None,
        event_path: Some(event),
    };
    let mut request = scope_request("helm", &fixture);
    request.github = true;
    let report = evaluate_fixture(&fixture, &request, &github);
    assert_invariants(&report);
    assert_eq!(report.base, Some(revision(main)));
    assert_eq!(report.head, Some(revision(merged)));
    assert_eq!(report.decision, Decision::Run);
    assert_eq!(reason_paths(&report.reasons[0]), vec!["demo/feature.yaml"]);
}

#[test]
fn pull_request_non_merge_prefers_origin_merge_base_over_event_base() {
    let fixture = Fixture::new();
    let root = fixture.commit_on_main(
        None,
        &[
            (CONFIG_PATH, CONFIG),
            ("demo/Chart.yaml", "v1"),
            ("main.txt", "v1"),
        ],
        &[],
    );
    let branch_point = fixture.commit_on_main(Some(root), &[("shared.txt", "a")], &[]);
    let main = fixture.commit(None, &[("main.txt", "main")], &[], &[branch_point]);
    let head = fixture.commit(
        Some(branch_point),
        &[("demo/Chart.yaml", "v2")],
        &[],
        &[branch_point],
    );
    fixture.set_ref("refs/heads/main", head);
    fixture.set_ref("refs/remotes/origin/main", main);
    let event = fixture.event_file(&format!(
        "{{\"pull_request\":{{\"base\":{{\"sha\":\"{root}\"}}}}}}"
    ));
    let github = GitHubContext {
        event_name: Some("pull_request".to_owned()),
        base_ref: Some("main".to_owned()),
        event_path: Some(event),
    };
    let mut request = scope_request("helm", &fixture);
    request.github = true;
    let report = evaluate_fixture(&fixture, &request, &github);
    assert_invariants(&report);
    assert_eq!(report.base, Some(revision(branch_point)));
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::Run);
    assert_eq!(
        report
            .targets
            .iter()
            .map(Target::as_str)
            .collect::<Vec<_>>(),
        vec!["demo"]
    );
}

#[test]
fn pull_request_non_merge_falls_back_to_event_base_sha() {
    let fixture = Fixture::new();
    let root = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let base = fixture.commit_on_main(Some(root), &[("main.txt", "a")], &[]);
    let head = fixture.commit_on_main(Some(base), &[("demo/Chart.yaml", "v2")], &[]);
    let event = fixture.event_file(&format!(
        "{{\"pull_request\":{{\"base\":{{\"sha\":\"{base}\"}}}}}}"
    ));
    let github = GitHubContext {
        event_name: Some("pull_request".to_owned()),
        base_ref: Some("main".to_owned()),
        event_path: Some(event),
    };
    let mut request = scope_request("helm", &fixture);
    request.github = true;
    let report = evaluate_fixture(&fixture, &request, &github);
    assert_invariants(&report);
    assert_eq!(report.base, Some(revision(base)));
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::Run);
}

#[test]
fn push_uses_the_event_before_commit() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let head = fixture.commit_on_main(Some(base), &[("demo/Chart.yaml", "v2")], &[]);
    let event = fixture.event_file(&format!("{{\"before\":\"{base}\"}}"));
    let github = GitHubContext {
        event_name: Some("push".to_owned()),
        base_ref: None,
        event_path: Some(event),
    };
    let mut request = scope_request("helm", &fixture);
    request.github = true;
    let report = evaluate_fixture(&fixture, &request, &github);
    assert_invariants(&report);
    assert_eq!(report.base, Some(revision(base)));
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::Run);
}

#[test]
fn push_with_zero_before_is_uncertain() {
    let fixture = Fixture::new();
    let head = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let event = fixture.event_file(&format!("{{\"before\":\"{}\"}}", "0".repeat(40)));
    let github = GitHubContext {
        event_name: Some("push".to_owned()),
        base_ref: None,
        event_path: Some(event),
    };
    let mut request = scope_request("helm", &fixture);
    request.github = true;
    let report = evaluate_fixture(&fixture, &request, &github);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.uncertain);
    assert_eq!(report.head, Some(revision(head)));
    assert!(matches!(report.reasons[0], Reason::Uncertain { .. }));
}

#[test]
fn pull_request_without_a_resolvable_base_is_uncertain() {
    let fixture = Fixture::new();
    let root = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let head = fixture.commit_on_main(Some(root), &[("demo/Chart.yaml", "v2")], &[]);
    let github = GitHubContext {
        event_name: Some("pull_request".to_owned()),
        base_ref: Some("main".to_owned()),
        event_path: None,
    };
    let mut request = scope_request("helm", &fixture);
    request.github = true;
    let report = evaluate_fixture(&fixture, &request, &github);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.uncertain);
    assert_eq!(report.head, Some(revision(head)));
    assert!(matches!(report.reasons[0], Reason::Uncertain { .. }));
}

#[test]
fn workflow_dispatch_is_uncertain() {
    let fixture = Fixture::new();
    let head = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let github = GitHubContext {
        event_name: Some("workflow_dispatch".to_owned()),
        base_ref: None,
        event_path: None,
    };
    let mut request = scope_request("helm", &fixture);
    request.github = true;
    let report = evaluate_fixture(&fixture, &request, &github);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.uncertain);
    assert_eq!(report.head, Some(revision(head)));
    assert!(report.base.is_none());
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("workflow_dispatch"));
}

#[test]
fn shallow_history_is_uncertain() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let head = fixture.commit_on_main(Some(base), &[("demo/Chart.yaml", "v2")], &[]);
    fs::write(fixture.path().join(".git/shallow"), format!("{head}\n"))
        .expect("write shallow file");
    let mut request = scope_request("helm", &fixture);
    request.base = Some(revision(base));
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.uncertain);
    assert!(matches!(report.reasons[0], Reason::Uncertain { .. }));
}

#[test]
fn renames_and_deletions_select_the_changed_chart() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[
            (CONFIG_PATH, CONFIG),
            ("demo/Chart.yaml", "chart"),
            ("demo/old.yaml", "same contents"),
            ("demo/templates/deleted.yaml", "gone"),
        ],
        &[],
    );
    let renamed = fixture.commit_on_main(
        Some(base),
        &[("demo/new.yaml", "same contents")],
        &["demo/old.yaml", "demo/templates/deleted.yaml"],
    );
    let request = scope_request("helm", &fixture);
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(renamed)));
    assert_eq!(report.decision, Decision::Run);
    assert_eq!(
        report
            .targets
            .iter()
            .map(Target::as_str)
            .collect::<Vec<_>>(),
        vec!["demo"]
    );
    let paths = reason_paths(&report.reasons[0]);
    assert!(paths.contains(&"demo/new.yaml"));
    assert!(paths.contains(&"demo/old.yaml"));
    assert!(paths.contains(&"demo/templates/deleted.yaml"));
}

#[test]
fn removing_or_moving_a_chart_forces_a_full_run() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[
            (CONFIG_PATH, CONFIG),
            ("old/Chart.yaml", "chart"),
            ("keep/Chart.yaml", "keep"),
        ],
        &[],
    );
    let _moved = fixture.commit_on_main(
        Some(base),
        &[("new/Chart.yaml", "chart")],
        &["old/Chart.yaml"],
    );
    let request = scope_request("helm", &fixture);
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    let Reason::UnitRemoved { units } = &report.reasons[0] else {
        panic!("expected unit_removed reason");
    };
    assert_eq!(
        units.iter().map(Target::as_str).collect::<Vec<_>>(),
        vec!["old"]
    );
}

#[test]
fn kustomize_discovery_selects_the_deepest_root() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[
            (CONFIG_PATH, CONFIG),
            ("stack/kustomization.yaml", "resources: [child]"),
            ("stack/child/kustomization.yaml", "resources: [config.yaml]"),
            ("stack/child/config.yaml", "v1"),
            ("stack/other.yaml", "v1"),
        ],
        &[],
    );
    let nested = fixture.commit_on_main(Some(base), &[("stack/child/config.yaml", "v2")], &[]);
    let request = scope_request("kustomize", &fixture);
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(nested)));
    assert_eq!(report.decision, Decision::Run);
    assert_eq!(
        report
            .targets
            .iter()
            .map(Target::as_str)
            .collect::<Vec<_>>(),
        vec!["stack/child"]
    );

    let parent = fixture.commit_on_main(Some(nested), &[("stack/other.yaml", "v2")], &[]);
    let mut request = scope_request("kustomize", &fixture);
    request.base = Some(revision(nested));
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(parent)));
    assert_eq!(
        report
            .targets
            .iter()
            .map(Target::as_str)
            .collect::<Vec<_>>(),
        vec!["stack"]
    );
}

#[test]
fn changing_the_resolved_config_forces_a_full_run() {
    let fixture = Fixture::new();
    let original = format!("{CONFIG}\n# original");
    let updated = format!("{CONFIG}\n# updated");
    let base = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, &original), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let head = fixture.commit_on_main(
        Some(base),
        &[(CONFIG_PATH, &updated), ("demo/Chart.yaml", "v2")],
        &[],
    );
    fixture.write_file(CONFIG_PATH, &updated);
    let config = ChangesConfig::parse(&updated).expect("updated config");
    let mut request = scope_request("helm", &fixture);
    request.config_path = fixture.path().join(CONFIG_PATH);
    let report = evaluate_blocking_with_context(
        &config,
        &request,
        &GitHubContext::default(),
        Some(fixture.path()),
    )
    .expect("evaluate changes");
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(matches!(report.reasons[0], Reason::ConfigChanged { .. }));
    assert_eq!(reason_paths(&report.reasons[0]), vec![CONFIG_PATH]);
}

#[test]
fn full_on_path_forces_a_full_run() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[
            (CONFIG_PATH, CONFIG),
            ("demo/Chart.yaml", "v1"),
            ("apps/values.yaml", "v1"),
        ],
        &[],
    );
    let head = fixture.commit_on_main(
        Some(base),
        &[("apps/values.yaml", "v2"), ("demo/Chart.yaml", "v2")],
        &[],
    );
    let request = scope_request("helm", &fixture);
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(matches!(report.reasons[0], Reason::FullOn { .. }));
    assert_eq!(reason_paths(&report.reasons[0]), vec!["apps/values.yaml"]);
}

#[test]
fn missing_explicit_base_revision_is_uncertain() {
    let fixture = Fixture::new();
    let head = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let mut request = scope_request("helm", &fixture);
    request.base =
        Some(Revision::new("0000000000000000000000000000000000000000").expect("revision"));
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.uncertain);
    assert_eq!(report.head, Some(revision(head)));
    assert!(matches!(report.reasons[0], Reason::Uncertain { .. }));
}

#[test]
fn unknown_github_event_name_is_uncertain() {
    let fixture = Fixture::new();
    let head = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let github = GitHubContext {
        event_name: Some("schedule".to_owned()),
        base_ref: None,
        event_path: None,
    };
    let mut request = scope_request("helm", &fixture);
    request.github = true;
    let report = evaluate_fixture(&fixture, &request, &github);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.uncertain);
    assert_eq!(report.head, Some(revision(head)));
    assert!(report.base.is_none());
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("schedule"), "{message}");
    assert!(message.contains("unsupported"), "{message}");
}

#[test]
fn malformed_github_event_json_is_uncertain() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let head = fixture.commit_on_main(Some(base), &[("demo/Chart.yaml", "v2")], &[]);
    let event = fixture.event_file("{not valid json");
    let github = GitHubContext {
        event_name: Some("push".to_owned()),
        base_ref: None,
        event_path: Some(event),
    };
    let mut request = scope_request("helm", &fixture);
    request.github = true;
    let report = evaluate_fixture(&fixture, &request, &github);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.uncertain);
    assert_eq!(report.head, Some(revision(head)));
    assert!(report.base.is_none());
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(
        message.contains("cannot read push event payload"),
        "{message}"
    );
    assert!(message.contains("cannot parse"), "{message}");
}

#[test]
fn explicit_head_without_base_uses_the_head_parent() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let head = fixture.commit_on_main(Some(base), &[("demo/Chart.yaml", "v2")], &[]);
    let mut request = scope_request("helm", &fixture);
    request.head = Some(revision(head));
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.base, Some(revision(base)));
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::Run);
    assert_eq!(
        report
            .targets
            .iter()
            .map(Target::as_str)
            .collect::<Vec<_>>(),
        vec!["demo"]
    );
}

#[test]
fn removing_or_moving_a_kustomization_forces_a_full_run() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[
            (CONFIG_PATH, CONFIG),
            ("old/kustomization.yaml", "resources: []"),
            ("keep/kustomization.yaml", "resources: []"),
        ],
        &[],
    );
    let _head = fixture.commit_on_main(
        Some(base),
        &[("new/kustomization.yaml", "resources: []")],
        &["old/kustomization.yaml"],
    );
    let request = scope_request("kustomize", &fixture);
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    let Reason::UnitRemoved { units } = &report.reasons[0] else {
        panic!("expected unit_removed reason");
    };
    assert_eq!(
        units.iter().map(Target::as_str).collect::<Vec<_>>(),
        vec!["old"]
    );
}

#[test]
fn root_kustomization_is_discovered_as_the_root_target() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[
            (CONFIG_PATH, CONFIG),
            ("kustomization.yaml", "resources: [manifests]\n"),
            ("manifests/app.yaml", "v1"),
        ],
        &[],
    );
    let head = fixture.commit_on_main(
        Some(base),
        &[("kustomization.yaml", "resources: [manifests]\n# v2\n")],
        &[],
    );
    let request = scope_request("kustomize", &fixture);
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::Run);
    assert_eq!(
        report
            .targets
            .iter()
            .map(Target::as_str)
            .collect::<Vec<_>>(),
        vec!["."]
    );
    assert_eq!(reason_paths(&report.reasons[0]), vec!["kustomization.yaml"]);
}

#[test]
fn all_on_a_root_commit_reports_no_base() {
    let fixture = Fixture::new();
    let head = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let mut request = scope_request("helm", &fixture);
    request.all = true;
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert_eq!(report.head, Some(revision(head)));
    assert!(report.base.is_none());
    assert_eq!(report.reasons, vec![Reason::All]);
}

#[test]
fn relative_config_path_is_resolved_from_the_worktree() {
    let fixture = Fixture::new();
    let original = format!("{CONFIG}\n# original");
    let updated = format!("{CONFIG}\n# updated");
    let base = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, &original), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let head = fixture.commit_on_main(
        Some(base),
        &[(CONFIG_PATH, &updated), ("demo/Chart.yaml", "v2")],
        &[],
    );
    fixture.write_file(CONFIG_PATH, &updated);
    let config = ChangesConfig::parse(&updated).expect("updated config");
    let request = ChangesRequest {
        scope: ScopeName::new("helm").expect("scope name"),
        config_path: PathBuf::from(CONFIG_PATH),
        base: None,
        head: None,
        github: false,
        all: false,
    };
    let report = evaluate_blocking_with_context(
        &config,
        &request,
        &GitHubContext::default(),
        Some(fixture.path()),
    )
    .expect("evaluate changes");
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::RunFull);
    assert!(matches!(report.reasons[0], Reason::ConfigChanged { .. }));
    assert_eq!(reason_paths(&report.reasons[0]), vec![CONFIG_PATH]);
}

#[cfg(unix)]
fn make_config_symlink(fixture: &Fixture, target: &str) {
    use std::os::unix::fs::symlink;

    let link = fixture.path().join(CONFIG_PATH);
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).expect("create config directory");
    }
    symlink(target, link).expect("create config symlink");
}

#[cfg(unix)]
#[test]
fn replacing_config_with_symlink_to_unchanged_target_is_uncertain() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[
            (CONFIG_PATH, CONFIG),
            ("config/base.toml", CONFIG),
            ("demo/Chart.yaml", "v1"),
        ],
        &[],
    );
    let head = fixture.commit_with_links(
        Some(base),
        &[("demo/Chart.yaml", "v2")],
        &[(CONFIG_PATH, "../config/base.toml")],
        &[],
        &[base],
    );
    fixture.set_ref("refs/heads/main", head);
    fixture.write_file("config/base.toml", CONFIG);
    make_config_symlink(&fixture, "../config/base.toml");
    let request = ChangesRequest {
        scope: ScopeName::new("helm").expect("scope name"),
        config_path: fixture.path().join(CONFIG_PATH),
        base: None,
        head: None,
        github: false,
        all: false,
    };
    let report = evaluate_fixture(&fixture, &request, &GitHubContext::default());
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(report.uncertain);
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("symbolic link"), "{message}");
}

#[cfg(unix)]
#[test]
fn changing_a_symlinked_config_target_is_uncertain() {
    let fixture = Fixture::new();
    let updated = format!("{CONFIG}\n# updated");
    let base = fixture.commit_with_links(
        None,
        &[("config/base.toml", CONFIG), ("demo/Chart.yaml", "v1")],
        &[(CONFIG_PATH, "../config/base.toml")],
        &[],
        &[],
    );
    fixture.set_ref("refs/heads/main", base);
    let head = fixture.commit_with_links(
        Some(base),
        &[("config/base.toml", &updated), ("demo/Chart.yaml", "v2")],
        &[(CONFIG_PATH, "../config/base.toml")],
        &[],
        &[base],
    );
    fixture.set_ref("refs/heads/main", head);
    fixture.write_file("config/base.toml", &updated);
    make_config_symlink(&fixture, "../config/base.toml");
    let config = ChangesConfig::parse(&updated).expect("updated config");
    let request = ChangesRequest {
        scope: ScopeName::new("helm").expect("scope name"),
        config_path: fixture.path().join(CONFIG_PATH),
        base: None,
        head: None,
        github: false,
        all: false,
    };
    let report = evaluate_blocking_with_context(
        &config,
        &request,
        &GitHubContext::default(),
        Some(fixture.path()),
    )
    .expect("evaluate changes");
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(report.uncertain);
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("symbolic link"), "{message}");
}

#[cfg(unix)]
#[test]
fn symlinked_config_parent_with_retargeted_config_symlink_is_uncertain() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let base = fixture.commit_with_links(
        None,
        &[
            ("target1.toml", CONFIG),
            ("target2.toml", CONFIG),
            ("demo/Chart.yaml", "v1"),
        ],
        &[(".github", "cfg"), ("cfg/changes.toml", "../target1.toml")],
        &[],
        &[],
    );
    fixture.set_ref("refs/heads/main", base);
    let head = fixture.commit_with_links(
        Some(base),
        &[],
        &[(".github", "cfg"), ("cfg/changes.toml", "../target2.toml")],
        &[],
        &[base],
    );
    fixture.set_ref("refs/heads/main", head);
    fixture.write_file("target1.toml", CONFIG);
    fixture.write_file("target2.toml", CONFIG);
    fs::create_dir_all(fixture.path().join("cfg")).expect("create cfg directory");
    symlink("cfg", fixture.path().join(".github")).expect("create parent symlink");
    symlink("../target2.toml", fixture.path().join("cfg/changes.toml"))
        .expect("create config symlink");
    let request = ChangesRequest {
        scope: ScopeName::new("helm").expect("scope name"),
        config_path: fixture.path().join(CONFIG_PATH),
        base: None,
        head: None,
        github: false,
        all: false,
    };
    let report = evaluate_fixture(&fixture, &request, &GitHubContext::default());
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(report.uncertain);
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("symbolic link"), "{message}");
}

#[cfg(unix)]
#[test]
fn symlinked_config_parent_with_retargeted_nested_symlink_is_uncertain() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let base = fixture.commit_with_links(
        None,
        &[
            ("target1/changes.toml", CONFIG),
            ("target2/changes.toml", CONFIG),
            ("demo/Chart.yaml", "v1"),
        ],
        &[(".github", "cfg"), ("cfg/nested", "../target1")],
        &[],
        &[],
    );
    fixture.set_ref("refs/heads/main", base);
    let head = fixture.commit_with_links(
        Some(base),
        &[],
        &[(".github", "cfg"), ("cfg/nested", "../target2")],
        &[],
        &[base],
    );
    fixture.set_ref("refs/heads/main", head);
    fixture.write_file("target1/changes.toml", CONFIG);
    fixture.write_file("target2/changes.toml", CONFIG);
    fs::create_dir_all(fixture.path().join("cfg")).expect("create cfg directory");
    symlink("cfg", fixture.path().join(".github")).expect("create parent symlink");
    symlink("../target1", fixture.path().join("cfg/nested")).expect("create nested symlink");
    let request = ChangesRequest {
        scope: ScopeName::new("helm").expect("scope name"),
        config_path: fixture.path().join(".github/nested/changes.toml"),
        base: None,
        head: None,
        github: false,
        all: false,
    };
    let report = evaluate_fixture(&fixture, &request, &GitHubContext::default());
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(report.uncertain);
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("symbolic link"), "{message}");
}

#[cfg(unix)]
fn assert_outside_config_is_uncertain(parent_is_symlink: bool) {
    use std::os::unix::fs::symlink;

    let outside = tempfile::tempdir().expect("outside tempdir");
    fs::write(outside.path().join("changes.toml"), CONFIG).expect("write outside config");
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let head = fixture.commit_on_main(Some(base), &[("demo/Chart.yaml", "v2")], &[]);
    if parent_is_symlink {
        symlink(outside.path(), fixture.path().join(".github")).expect("symlink config directory");
    } else {
        fs::create_dir_all(fixture.path().join(".github")).expect("create config directory");
        symlink(
            outside.path().join("changes.toml"),
            fixture.path().join(CONFIG_PATH),
        )
        .expect("symlink config file");
    }
    let request = ChangesRequest {
        scope: ScopeName::new("helm").expect("scope name"),
        config_path: fixture.path().join(CONFIG_PATH),
        base: None,
        head: None,
        github: false,
        all: false,
    };
    let report = evaluate_fixture(&fixture, &request, &GitHubContext::default());
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.uncertain);
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.base, Some(revision(base)));
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(
        message.contains("outside the repository work tree"),
        "{message}"
    );
}

#[cfg(unix)]
#[test]
fn config_file_symlink_outside_the_worktree_is_uncertain() {
    assert_outside_config_is_uncertain(false);
}

#[cfg(unix)]
#[test]
fn config_parent_symlink_outside_the_worktree_is_uncertain() {
    assert_outside_config_is_uncertain(true);
}

#[cfg(unix)]
#[test]
fn dot_component_config_paths_are_uncertain() {
    use std::os::unix::fs::symlink;

    let outside = tempfile::tempdir().expect("outside tempdir");
    fs::create_dir_all(outside.path().join("dir")).expect("create outside directory");
    fs::create_dir_all(outside.path().join(".github")).expect("create outside config directory");
    fs::write(outside.path().join(".github/changes.toml"), CONFIG).expect("write outside config");
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let head = fixture.commit_on_main(Some(base), &[], &[]);
    fixture.write_file(CONFIG_PATH, CONFIG);
    symlink(outside.path().join("dir"), fixture.path().join("sub"))
        .expect("create symlink to outside directory");
    for config_path in [
        PathBuf::from("sub/../.github/changes.toml"),
        fixture.path().join("sub/../.github/changes.toml"),
    ] {
        let request = ChangesRequest {
            scope: ScopeName::new("helm").expect("scope name"),
            config_path,
            base: None,
            head: None,
            github: false,
            all: false,
        };
        let report = evaluate_fixture(&fixture, &request, &GitHubContext::default());
        assert_invariants(&report);
        assert_eq!(report.head, Some(revision(head)));
        assert_eq!(report.decision, Decision::RunFull);
        assert!(report.targets.is_empty());
        assert!(report.uncertain);
        let Reason::Uncertain { message } = &report.reasons[0] else {
            panic!("expected uncertain reason");
        };
        assert!(message.contains("'.' or '..'"), "{message}");
    }
}

#[cfg(unix)]
#[test]
fn config_symlink_only_in_base_tree_is_uncertain() {
    let fixture = Fixture::new();
    let base = fixture.commit_with_links(
        None,
        &[("config/target.toml", CONFIG), ("demo/Chart.yaml", "v1")],
        &[(CONFIG_PATH, "../config/target.toml")],
        &[],
        &[],
    );
    fixture.set_ref("refs/heads/main", base);
    let head = fixture.commit_with_links(
        Some(base),
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v2")],
        &[],
        &[],
        &[base],
    );
    fixture.set_ref("refs/heads/main", head);
    fixture.write_file("config/target.toml", CONFIG);
    fixture.write_file("demo/Chart.yaml", "v2");
    let request = scope_request("helm", &fixture);
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(report.uncertain);
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("symbolic link"), "{message}");
    assert!(message.contains("base tree"), "{message}");
}

#[cfg(unix)]
#[test]
fn config_symlink_only_in_head_tree_is_uncertain() {
    let fixture = Fixture::new();
    let base = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let head = fixture.commit_with_links(
        Some(base),
        &[("config/target.toml", CONFIG), ("demo/Chart.yaml", "v2")],
        &[(CONFIG_PATH, "../config/target.toml")],
        &[],
        &[base],
    );
    fixture.set_ref("refs/heads/main", head);
    fixture.write_file("config/target.toml", CONFIG);
    fixture.write_file("demo/Chart.yaml", "v2");
    let request = scope_request("helm", &fixture);
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(report.uncertain);
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("symbolic link"), "{message}");
    assert!(message.contains("head tree"), "{message}");
}

#[cfg(unix)]
#[test]
fn deeper_tree_component_symlink_under_ordinary_parent_is_uncertain() {
    let fixture = Fixture::new();
    let config_path = ".github/nested/changes.toml";
    let base = fixture.commit_with_links(
        None,
        &[("config/changes.toml", CONFIG), ("demo/Chart.yaml", "v1")],
        &[(".github/nested", "../config")],
        &[],
        &[],
    );
    fixture.set_ref("refs/heads/main", base);
    let head = fixture.commit_with_links(Some(base), &[], &[], &[], &[base]);
    fixture.set_ref("refs/heads/main", head);
    fixture.write_file("config/changes.toml", CONFIG);
    fixture.write_file("demo/Chart.yaml", "v1");
    fixture.write_file(config_path, CONFIG);
    let request = ChangesRequest {
        scope: ScopeName::new("helm").expect("scope name"),
        config_path: fixture.path().join(config_path),
        base: None,
        head: None,
        github: false,
        all: false,
    };
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(report.uncertain);
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("symbolic link"), "{message}");
    assert!(message.contains(".github/nested"), "{message}");
}

#[cfg(unix)]
#[test]
fn deeper_worktree_component_symlink_under_ordinary_parent_is_uncertain() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let config_path = ".github/nested/changes.toml";
    let base = fixture.commit_on_main(
        None,
        &[
            (config_path, CONFIG),
            ("config/changes.toml", CONFIG),
            ("demo/Chart.yaml", "v1"),
        ],
        &[],
    );
    let head = fixture.commit_on_main(Some(base), &[("demo/Chart.yaml", "v2")], &[]);
    fixture.write_file("config/changes.toml", CONFIG);
    fixture.write_file("demo/Chart.yaml", "v2");
    fs::create_dir_all(fixture.path().join(".github")).expect("create ordinary .github directory");
    symlink("../config", fixture.path().join(".github/nested"))
        .expect("create nested worktree symlink");
    let request = ChangesRequest {
        scope: ScopeName::new("helm").expect("scope name"),
        config_path: fixture.path().join(config_path),
        base: None,
        head: None,
        github: false,
        all: false,
    };
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.head, Some(revision(head)));
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(report.uncertain);
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("symbolic link"), "{message}");
    assert!(message.contains("repository work tree"), "{message}");
    assert!(message.contains(".github/nested"), "{message}");
}

#[test]
fn gitlink_intermediate_config_component_is_uncertain() {
    let fixture = Fixture::new();
    let gitlink_target = fixture.commit_on_main(None, &[("nested/Chart.yaml", "v1")], &[]);
    let base = fixture.commit_with_entries(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
        &[("sub", gitlink_target)],
        &[],
        &[],
    );
    fixture.set_ref("refs/heads/main", base);
    let head = fixture.commit_with_entries(Some(base), &[], &[], &[], &[], &[base]);
    fixture.set_ref("refs/heads/main", head);
    fixture.write_file(CONFIG_PATH, CONFIG);
    fixture.write_file("sub/.github/changes.toml", CONFIG);
    let request = ChangesRequest {
        scope: ScopeName::new("helm").expect("scope name"),
        config_path: fixture.path().join("sub/.github/changes.toml"),
        base: None,
        head: None,
        github: false,
        all: false,
    };
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(report.uncertain);
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("non-directory entry sub"), "{message}");
    assert!(message.contains("entry mode commit"), "{message}");
}

#[test]
fn gitlink_final_config_entry_is_uncertain() {
    let fixture = Fixture::new();
    let gitlink_target = fixture.commit_on_main(None, &[("nested/Chart.yaml", "v1")], &[]);
    let base = fixture.commit_with_entries(
        None,
        &[("demo/Chart.yaml", "v1")],
        &[],
        &[(CONFIG_PATH, gitlink_target)],
        &[],
        &[],
    );
    fixture.set_ref("refs/heads/main", base);
    let head = fixture.commit_with_entries(
        Some(base),
        &[("demo/Chart.yaml", "v2")],
        &[],
        &[],
        &[],
        &[base],
    );
    fixture.set_ref("refs/heads/main", head);
    let request = scope_request("helm", &fixture);
    let report = evaluate_local(&fixture, &request);
    assert_invariants(&report);
    assert_eq!(report.decision, Decision::RunFull);
    assert!(report.targets.is_empty());
    assert!(report.uncertain);
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(
        message.contains("not a regular file in the base tree"),
        "{message}"
    );
    assert!(message.contains("entry mode commit"), "{message}");
}

#[test]
fn missing_explicit_base_revision_does_not_print_debug_newtype() {
    let fixture = Fixture::new();
    let _head = fixture.commit_on_main(
        None,
        &[(CONFIG_PATH, CONFIG), ("demo/Chart.yaml", "v1")],
        &[],
    );
    let mut request = scope_request("helm", &fixture);
    request.base =
        Some(Revision::new("0000000000000000000000000000000000000000").expect("revision"));
    let report = evaluate_local(&fixture, &request);
    assert_eq!(report.decision, Decision::RunFull);
    let Reason::Uncertain { message } = &report.reasons[0] else {
        panic!("expected uncertain reason");
    };
    assert!(message.contains("0000000000000000000000000000000000000000"));
    assert!(!message.contains("Revision("), "{message}");
}
