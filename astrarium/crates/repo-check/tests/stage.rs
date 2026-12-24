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
