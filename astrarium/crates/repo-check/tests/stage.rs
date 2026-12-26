//! Stage integration tests using a temporary repository and fake command runner.

use std::path::Path;
use std::sync::Arc;

use astrarium_test_support::FakeCommandRunner;
use astrarium_toolchain::command::RealCommandRunner;

use repo_check::check::{CheckOptions, Stage, StageFilters, run};
use repo_check::helm::Profile;
use repo_check::tools::{AvailableTools, WhichToolProbe};

fn write(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent directory");
    }
    std::fs::write(path, contents).expect("fixture file");
}

#[tokio::test]
async fn helm_stage_renders_profiles_and_notes_skipped_kustomize_entries() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        "demo/Chart.yaml",
        "apiVersion: v2\nname: demo\nversion: 0.1.0\n",
    );
    write(
        root,
        "demo/templates/configmap.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: demo\n",
    );
    write(root, "demo/values-prod.yaml", "image: prod\n");
    write(root, "demo/values-kind.yaml", "image: kind\n");
    write(root, "e2e/values-common.yaml", "global:\n  e2e: {}\n");
    write(
        root,
        "kustomized/kustomization.yaml",
        "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n",
    );
    write(
        root,
        "apps/values.yaml",
        r"
projects:
  - name: proj
    destinations:
      - namespace: demo
applications:
  - name: demo
    project: proj
    destination:
      namespace: demo
    source:
      path: demo
      helm:
        valueFiles:
          - values-prod.yaml
  - name: kustomized
    project: proj
    source:
      path: kustomized
",
    );

    let runner = Arc::new(FakeCommandRunner::new());
    let outcome = run(
        &CheckOptions {
            root: root.to_path_buf(),
            stages: vec![Stage::Helm],
            filters: StageFilters::default(),
        },
        runner.clone(),
        &AvailableTools,
    )
    .await;
    assert!(!outcome.report.has_findings(), "{}", outcome.render());
    assert_eq!(outcome.rendered.len(), 3);
    assert_eq!(outcome.skipped_kustomize, vec!["kustomized".to_owned()]);
    assert!(outcome.summaries.iter().any(|summary| {
        summary.note.as_deref().is_some_and(|note| {
            note.contains("skipped 1 Kustomize catalogue entry in helm stage: kustomized")
        })
    }));
    assert_eq!(outcome.rendered[0].profile, Profile::Default);
    assert_eq!(outcome.rendered[0].subject, "chart demo (default)");
    assert!(
        outcome
            .rendered
            .iter()
            .any(|unit| unit.subject == "app demo (prod)")
    );
    assert!(
        outcome
            .rendered
            .iter()
            .any(|unit| unit.subject == "app demo (kind)")
    );
    assert!(
        runner
            .calls()
            .iter()
            .any(|call| call.program == "kubeconform")
    );
}

#[tokio::test]
#[ignore = "requires helm/kubeconform and network access; run explicitly"]
async fn real_stalwart_upgrade_from_baseline_has_no_probe_jobs() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    if !root.join("apps/values.yaml").is_file() {
        return;
    }
    let outcome = run(
        &CheckOptions {
            root,
            stages: vec![Stage::Helm],
            filters: StageFilters {
                paths: Vec::new(),
                apps: vec!["stalwart".to_owned()],
            },
        },
        Arc::new(RealCommandRunner),
        &WhichToolProbe,
    )
    .await;
    assert!(!outcome.report.has_findings(), "{}", outcome.render());
    let kind = outcome
        .rendered
        .iter()
        .find(|unit| unit.subject == "app stalwart (kind)")
        .expect("stalwart kind render");
    let baseline = outcome
        .rendered
        .iter()
        .find(|unit| unit.subject == "app stalwart (upgrade-from)")
        .expect("stalwart upgrade-from render");
    let kind_documents =
        astrarium_suite::split_kubernetes_documents(&kind.raw_yaml).expect("kind documents");
    assert!(kind_documents.iter().any(|document| {
        document["kind"] == "Job"
            && document["metadata"]["labels"]["app.kubernetes.io/component"] == "e2e-probe"
    }));
    let baseline_documents = astrarium_suite::split_kubernetes_documents(&baseline.raw_yaml)
        .expect("baseline documents");
    let baseline_jobs: Vec<_> = baseline_documents
        .iter()
        .filter(|document| document["kind"] == "Job")
        .collect();
    assert!(
        baseline_jobs.is_empty(),
        "upgrade-from baseline must disable e2e probes: {baseline_jobs:?}"
    );
}

fn docs_yaml(docs: &[serde_json::Value]) -> String {
    let mut output = String::new();
    for doc in docs {
        output.push_str("---\n");
        output.push_str(&serde_json::to_string(doc).expect("json"));
        output.push('\n');
    }
    output
}

fn policy_root_docs(argo_cd_sync_options: &[&str]) -> String {
    let repo = "https://github.com/mkroman/k8s";
    let sync_options: Vec<serde_json::Value> = argo_cd_sync_options
        .iter()
        .map(|option| serde_json::Value::String((*option).to_owned()))
        .collect();
    docs_yaml(&[
        serde_json::json!({
            "apiVersion": "v1",
            "kind": "Namespace",
            "metadata": {"name": "app-ns"}
        }),
        serde_json::json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "AppProject",
            "metadata": {"name": "proj"},
            "spec": {
                "sourceRepos": [repo],
                "destinations": [{"namespace": "app-ns", "name": "in-cluster"}],
                "clusterResourceWhitelist": [],
                "namespaceResourceBlacklist": []
            }
        }),
        serde_json::json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "Application",
            "metadata": {"name": "demo"},
            "spec": {
                "project": "proj",
                "destination": {"namespace": "app-ns", "name": "in-cluster"},
                "source": {"repoURL": repo, "path": "demo"}
            }
        }),
        serde_json::json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "Application",
            "metadata": {"name": "argo-cd"},
            "spec": {
                "project": "proj",
                "destination": {"namespace": "app-ns", "name": "in-cluster"},
                "source": {"repoURL": repo, "path": "argo-cd/overlays/production"},
                "syncPolicy": {
                    "automated": {"prune": false, "selfHeal": true},
                    "syncOptions": sync_options
                }
            }
        }),
    ])
}

fn policy_argo_docs(root_sync_options: &[&str]) -> String {
    let repo = "https://github.com/mkroman/k8s";
    let sync_options: Vec<serde_json::Value> = root_sync_options
        .iter()
        .map(|option| serde_json::Value::String((*option).to_owned()))
        .collect();
    docs_yaml(&[
        serde_json::json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "AppProject",
            "metadata": {"name": "production"},
            "spec": {
                "sourceRepos": ["*"],
                "destinations": [{"namespace": "*", "name": "in-cluster"}],
                "clusterResourceWhitelist": [{"group": "*", "kind": "*"}]
            }
        }),
        serde_json::json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "Application",
            "metadata": {"name": "apps"},
            "spec": {
                "project": "production",
                "destination": {"namespace": "app-ns", "name": "in-cluster"},
                "source": {"repoURL": repo, "path": "apps"},
                "syncPolicy": {
                    "automated": {},
                    "syncOptions": sync_options
                }
            }
        }),
    ])
}

async fn run_policies_only_fixture(
    root_sync_options: &[&str],
    argo_sync_options: &[&str],
) -> repo_check::check::CheckOutcome {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        "apps/Chart.yaml",
        "apiVersion: v2\nname: applications\nversion: 0.1.0\n",
    );
    write(
        root,
        "apps/values.yaml",
        "projects: []\napplications: []\napplicationSets: []\n",
    );
    write(
        root,
        "argo-cd/overlays/production/kustomization.yaml",
        "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n",
    );
    let runner = Arc::new(FakeCommandRunner::new());
    runner.push_output_for("--namespace", policy_root_docs(argo_sync_options));
    runner.push_output_for(
        "argo-cd/overlays/production",
        policy_argo_docs(root_sync_options),
    );
    run(
        &CheckOptions {
            root: root.to_path_buf(),
            stages: vec![Stage::Policies],
            filters: StageFilters::default(),
        },
        runner,
        &AvailableTools,
    )
    .await
}

#[tokio::test]
async fn policies_only_runs_required_render_stages_with_prerequisite_notes() {
    let outcome = run_policies_only_fixture(
        &["ServerSideApply=true", "ServerSideDiff=true"],
        &[
            "ApplyOutOfSyncOnly=true",
            "ServerSideApply=true",
            "ClientSideApplyMigration=false",
        ],
    )
    .await;
    assert!(!outcome.report.has_findings(), "{}", outcome.render());
    let stages: Vec<Stage> = outcome
        .summaries
        .iter()
        .map(|summary| summary.stage)
        .collect();
    assert_eq!(stages, vec![Stage::Kustomize, Stage::Helm, Stage::Policies]);
    let kustomize = &outcome.summaries[0];
    let helm = &outcome.summaries[1];
    assert!(
        kustomize
            .note
            .as_deref()
            .is_some_and(|note| note.contains("required by policies"))
    );
    assert!(
        helm.note
            .as_deref()
            .is_some_and(|note| note.contains("required by policies"))
    );
    assert!(outcome.summaries[2].checks > 0);
    assert_eq!(outcome.kustomization_outputs.len(), 1);
    let rendered = outcome.render();
    assert!(rendered.contains("policies: ok"), "{rendered}");
    assert!(rendered.contains("required by policies"), "{rendered}");
}

#[tokio::test]
async fn policies_only_surfaces_policy_findings_and_exits_nonzero() {
    let outcome = run_policies_only_fixture(&["ServerSideApply=true"], &[]).await;
    assert_eq!(outcome.exit_code(), 1);
    let rendered = outcome.render();
    assert!(rendered.contains("[root-apps-sync-options]"), "{rendered}");
    assert!(rendered.contains("[root-argocd-sync-policy]"), "{rendered}");
    assert!(rendered.contains("policies: 2 issue(s)"), "{rendered}");
}

async fn run_policies_only_with_filter(
    stages: Vec<Stage>,
    filter: &str,
) -> repo_check::check::CheckOutcome {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    write(
        root,
        "apps/Chart.yaml",
        "apiVersion: v2\nname: applications\nversion: 0.1.0\n",
    );
    write(
        root,
        "apps/values.yaml",
        "projects: []\napplications: []\napplicationSets: []\n",
    );
    write(
        root,
        "argo-cd/overlays/production/kustomization.yaml",
        "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n",
    );
    let runner = Arc::new(FakeCommandRunner::new());
    runner.push_output_for(
        "--namespace",
        policy_root_docs(&[
            "ApplyOutOfSyncOnly=true",
            "ServerSideApply=true",
            "ClientSideApplyMigration=false",
        ]),
    );
    let argo_docs = policy_argo_docs(&["ServerSideApply=true", "ServerSideDiff=true"]);
    runner.push_output_for("argo-cd/overlays/production", argo_docs.clone());
    runner.push_output_for("argo-cd/overlays/production", argo_docs);
    run(
        &CheckOptions {
            root: root.to_path_buf(),
            stages,
            filters: StageFilters {
                paths: vec![std::path::PathBuf::from(filter)],
                apps: Vec::new(),
            },
        },
        runner,
        &AvailableTools,
    )
    .await
}

#[tokio::test]
async fn policies_only_rejects_unmatched_and_invalid_path_filters() {
    for stages in [vec![Stage::Policies], vec![Stage::Yaml, Stage::Policies]] {
        let outcome = run_policies_only_with_filter(stages, "nonexistent").await;
        assert_eq!(outcome.exit_code(), 1, "{}", outcome.render());
        let rendered = outcome.render();
        assert!(
            rendered.contains("no Helm or Kustomize targets match --path nonexistent"),
            "{rendered}"
        );
        assert!(rendered.contains("policies: 1 issue(s)"), "{rendered}");
    }

    let invalid = run_policies_only_with_filter(vec![Stage::Policies], "../outside").await;
    assert_eq!(invalid.exit_code(), 1);
    assert!(
        invalid
            .render()
            .contains("path filter escapes the repository root"),
        "{}",
        invalid.render()
    );
}
