//! Integration tests for the cross-resource policy stage on temporary
//! repository fixtures.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use astrarium_test_support::FakeCommandRunner;
use serde_json::{Value, json};

use repo_check::check::StageFilters;
use repo_check::kustomize::KustomizationOutput;
use repo_check::policies;
use repo_check::render::{Profile, RenderedUnit};
use repo_check::report::Report;
use repo_check::tools::AvailableTools;

const REPO: &str = "https://github.com/mkroman/k8s";

fn yaml(docs: &[Value]) -> String {
    let mut output = String::new();
    for document in docs {
        output.push_str("---\n");
        output.push_str(&serde_json::to_string(document).expect("json"));
        output.push('\n');
    }
    output
}

fn namespace(name: &str) -> Value {
    json!({"apiVersion": "v1", "kind": "Namespace", "metadata": {"name": name}})
}

fn project(name: &str, spec: &Value) -> Value {
    json!({
        "apiVersion": "argoproj.io/v1alpha1",
        "kind": "AppProject",
        "metadata": {"name": name, "namespace": "argocd"},
        "spec": spec
    })
}

fn application(
    name: &str,
    project_name: &str,
    namespace_name: &str,
    repo: &str,
    sync_policy: Option<Value>,
) -> Value {
    let mut spec = json!({
        "project": project_name,
        "destination": {"namespace": namespace_name},
        "source": {"repoURL": repo, "path": name}
    });
    if let Some(sync_policy) = sync_policy {
        spec["syncPolicy"] = sync_policy;
    }
    json!({
        "apiVersion": "argoproj.io/v1alpha1",
        "kind": "Application",
        "metadata": {"name": name, "namespace": "argocd"},
        "spec": spec
    })
}

fn root_argo_sync_policy() -> Value {
    json!({
        "automated": {},
        "syncOptions": ["ServerSideApply=true", "ServerSideDiff=true"]
    })
}

fn argo_cd_sync_policy() -> Value {
    json!({
        "automated": {"prune": false, "selfHeal": true},
        "syncOptions": [
            "ApplyOutOfSyncOnly=true",
            "ServerSideApply=true",
            "ClientSideApplyMigration=false"
        ]
    })
}

fn doc(api_version: &str, kind: &str, namespace_name: &str, name: &str) -> Value {
    json!({
        "apiVersion": api_version,
        "kind": kind,
        "metadata": {"name": name, "namespace": namespace_name}
    })
}

fn unit(
    subject: String,
    app: Option<&str>,
    profile: Profile,
    source_dir: &str,
    docs: &[Value],
) -> RenderedUnit {
    RenderedUnit {
        subject,
        app: app.map(str::to_owned),
        profile,
        source_dir: PathBuf::from(source_dir),
        release_name: app.unwrap_or("apps").to_owned(),
        namespace: "app-ns".to_owned(),
        raw_yaml: yaml(docs),
    }
}

struct Fixture {
    root_apps: Vec<Value>,
    argo_cd: Vec<Value>,
    helm_profiles: Vec<(String, Profile, Vec<Value>)>,
    kustomize_profiles: Vec<(String, Profile, Vec<Value>)>,
    files: Vec<(String, String)>,
}

impl Fixture {
    fn baseline() -> Self {
        let root_apps = vec![
            namespace("app-ns"),
            project(
                "proj",
                &json!({
                    "sourceRepos": [REPO],
                    "destinations": [{"namespace": "app-ns"}],
                    "clusterResourceWhitelist": [],
                    "namespaceResourceBlacklist": []
                }),
            ),
            application("demo", "proj", "app-ns", REPO, None),
            application(
                "argo-cd",
                "proj",
                "app-ns",
                REPO,
                Some(argo_cd_sync_policy()),
            ),
        ];
        let argo_cd = vec![
            project(
                "production",
                &json!({
                    "sourceRepos": ["*"],
                    "destinations": [{"namespace": "*"}],
                    "clusterResourceWhitelist": [{"group": "*", "kind": "*"}]
                }),
            ),
            application(
                "apps",
                "production",
                "app-ns",
                REPO,
                Some(root_argo_sync_policy()),
            ),
        ];
        let demo_prod = doc("apps/v1", "Deployment", "app-ns", "demo");
        let demo_kind = doc("v1", "ConfigMap", "app-ns", "demo");
        Self {
            root_apps,
            argo_cd,
            helm_profiles: vec![
                ("demo".to_owned(), Profile::Prod, vec![demo_prod]),
                ("demo".to_owned(), Profile::Kind, vec![demo_kind]),
            ],
            kustomize_profiles: Vec::new(),
            files: Vec::new(),
        }
    }

    async fn run(&self) -> Report {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path();
        for (relative, contents) in &self.files {
            write_file(root, relative, contents);
        }
        let mut helm_units = vec![unit(
            "chart apps (default)".to_owned(),
            None,
            Profile::Default,
            "apps",
            &self.root_apps,
        )];
        for (app, profile, docs) in &self.helm_profiles {
            helm_units.push(unit(
                format!("app {app} ({})", profile.as_str()),
                Some(app),
                *profile,
                app,
                docs,
            ));
        }
        let kustomize_units: Vec<RenderedUnit> = self
            .kustomize_profiles
            .iter()
            .map(|(app, profile, docs)| {
                unit(
                    format!("app {app} ({})", profile.as_str()),
                    Some(app),
                    *profile,
                    app,
                    docs,
                )
            })
            .collect();
        let kustomizations = vec![KustomizationOutput {
            directory: PathBuf::from("argo-cd/overlays/production"),
            file: PathBuf::from("argo-cd/overlays/production/kustomization.yaml"),
            raw_yaml: yaml(&self.argo_cd),
        }];
        let runner = Arc::new(FakeCommandRunner::new());
        policies::run(
            root,
            &StageFilters::default(),
            &helm_units,
            &kustomize_units,
            &kustomizations,
            runner,
            &AvailableTools,
        )
        .await
    }
}

fn write_file(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent directory");
    }
    std::fs::write(path, contents).expect("fixture file");
}

fn messages(report: &Report) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.message.as_str())
        .collect()
}

#[tokio::test]
async fn baseline_policy_fixture_passes() {
    let report = Fixture::baseline().run().await;
    assert_eq!(report.findings, Vec::new(), "{report}");
    assert!(report.checks > 0);
}

#[tokio::test]
async fn app_project_admission_rejects_missing_project_and_bad_destination_or_repo() {
    let mut fixture = Fixture::baseline();
    fixture.root_apps[2] = application("demo", "missing", "app-ns", REPO, None);
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[project-exists]"))
    );

    let mut fixture = Fixture::baseline();
    fixture.root_apps[2] = application("demo", "proj", "other-ns", REPO, None);
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[project-destination]"))
    );

    let mut fixture = Fixture::baseline();
    fixture.root_apps[2] = application("demo", "proj", "app-ns", "https://evil.test", None);
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[project-source-repo]"))
    );
}

#[tokio::test]
async fn app_project_admission_enforces_whitelist_blacklist_scope_and_unknown_crd() {
    let mut fixture = Fixture::baseline();
    fixture.helm_profiles[1] = (
        "demo".to_owned(),
        Profile::Kind,
        vec![doc(
            "networking.k8s.io/v1",
            "NetworkPolicy",
            "app-ns",
            "demo",
        )],
    );
    // Rendered projects from the chart materialize a default namespace blacklist.
    fixture.root_apps[1] = project(
        "proj",
        &json!({
            "sourceRepos": [REPO],
            "destinations": [{"namespace": "app-ns"}],
            "clusterResourceWhitelist": [],
            "namespaceResourceBlacklist": [
                {"group": "networking.k8s.io", "kind": "NetworkPolicy"}
            ]
        }),
    );
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[project-resource]"))
    );
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("NetworkPolicy/demo"))
    );

    let mut fixture = Fixture::baseline();
    fixture.helm_profiles[0] = (
        "demo".to_owned(),
        Profile::Prod,
        vec![doc(
            "rbac.authorization.k8s.io/v1",
            "ClusterRole",
            "",
            "demo",
        )],
    );
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[project-resource]")
                && message.contains("ClusterRole/demo"))
    );

    let mut fixture = Fixture::baseline();
    fixture.helm_profiles[0] = (
        "demo".to_owned(),
        Profile::Prod,
        vec![doc("example.test/v1", "Widget", "app-ns", "demo")],
    );
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[custom-resource-scope]")
                && message.contains("Widget/demo"))
    );
}

#[tokio::test]
async fn namespace_declarations_exempt_kube_system_and_accept_app_rendered_cnpg_system() {
    let mut fixture = Fixture::baseline();
    fixture.root_apps[1] = project(
        "proj",
        &json!({
            "sourceRepos": [REPO],
            "destinations": [{"namespace": "app-ns"}, {"namespace": "kube-system"}],
            "clusterResourceWhitelist": [],
            "namespaceResourceBlacklist": []
        }),
    );
    fixture.root_apps[2] = application("demo", "proj", "kube-system", REPO, None);
    let report = fixture.run().await;
    assert_eq!(report.findings, Vec::new(), "{report}");

    let mut fixture = Fixture::baseline();
    fixture.root_apps[1] = project(
        "proj",
        &json!({
            "sourceRepos": [REPO],
            "destinations": [
                {"namespace": "app-ns"},
                {"namespace": "cnpg-system"}
            ],
            "clusterResourceWhitelist": [
                {"group": "", "kind": "Namespace", "name": "cnpg-system"}
            ],
            "namespaceResourceBlacklist": []
        }),
    );
    fixture.root_apps[2] = application("demo", "proj", "cnpg-system", REPO, None);
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[namespace-declared]")
                && message.contains("cnpg-system"))
    );

    fixture.helm_profiles[0] = (
        "demo".to_owned(),
        Profile::Prod,
        vec![namespace("cnpg-system")],
    );
    let report = fixture.run().await;
    assert_eq!(report.findings, Vec::new(), "{report}");
}

#[tokio::test]
async fn root_apps_and_sync_policy_guards_report_violations() {
    let mut fixture = Fixture::baseline();
    fixture.argo_cd[1] = application(
        "apps",
        "production",
        "app-ns",
        REPO,
        Some(json!({"automated": {}, "syncOptions": ["ServerSideApply=true"]})),
    );
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[root-apps-sync-options]")
                && message.contains("ServerSideDiff=true"))
    );

    let mut fixture = Fixture::baseline();
    fixture.root_apps[3] = application(
        "argo-cd",
        "proj",
        "app-ns",
        REPO,
        Some(json!({
            "automated": {"prune": true, "selfHeal": true},
            "syncOptions": ["ServerSideApply=true"]
        })),
    );
    let report = fixture.run().await;
    let root_messages = messages(&report);
    assert!(
        root_messages
            .iter()
            .any(|message| message.contains("[root-argocd-sync-policy]")
                && message.contains("automated.prune=false"))
    );
    assert!(
        root_messages
            .iter()
            .any(|message| message.contains("ApplyOutOfSyncOnly=true"))
    );

    let mut fixture = Fixture::baseline();
    fixture.root_apps[2] = application(
        "demo",
        "proj",
        "app-ns",
        REPO,
        Some(json!({"syncOptions": ["ServerSideApply=true"]})),
    );
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[sync-policy-automated]"))
    );

    let mut fixture = Fixture::baseline();
    fixture.root_apps[2] = application(
        "demo",
        "proj",
        "app-ns",
        REPO,
        Some(json!({
            "automated": {"prune": false, "selfHeal": true},
            "syncOptions": ["ApplyOutOfSyncOnly=true"]
        })),
    );
    let report = fixture.run().await;
    assert_eq!(report.findings, Vec::new(), "{report}");
}

fn probe_job(app: &str, helm: bool) -> Value {
    let annotations = if helm {
        json!({
            "helm.sh/hook": "post-install,post-upgrade",
            "helm.sh/hook-delete-policy": "before-hook-creation,hook-succeeded"
        })
    } else {
        json!({
            "argocd.argoproj.io/hook": "PostSync",
            "argocd.argoproj.io/hook-delete-policy": "BeforeHookCreation,HookSucceeded"
        })
    };
    json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {
            "name": format!("e2e-{app}"),
            "labels": {
                "app.kubernetes.io/component": "e2e-probe",
                "e2e.uplink.io/app": app
            },
            "annotations": annotations
        },
        "spec": {
            "activeDeadlineSeconds": 120,
            "template": {
                "spec": {
                    "automountServiceAccountToken": false,
                    "securityContext": {
                        "runAsNonRoot": true,
                        "seccompProfile": {"type": "RuntimeDefault"}
                    },
                    "containers": [{
                        "name": "probe",
                        "securityContext": {
                            "allowPrivilegeEscalation": false,
                            "readOnlyRootFilesystem": true,
                            "capabilities": {"drop": ["ALL"]}
                        }
                    }]
                }
            }
        }
    })
}

fn probe_fixture() -> Fixture {
    let mut fixture = Fixture::baseline();
    fixture.files = vec![
        (
            "apps/values.yaml".to_owned(),
            r"
projects:
  - name: proj
    destinations:
      - namespace: app-ns
applications:
  - name: vector-agent
    project: proj
    destination:
      namespace: app-ns
    source:
      path: vector
  - name: vector-aggregator
    project: proj
    destination:
      namespace: app-ns
    source:
      path: vector
  - name: kustomize-probe
    project: proj
    destination:
      namespace: app-ns
    source:
      path: kustomize-probe
applicationSets: []
"
            .to_owned(),
        ),
        (
            "vector/Chart.yaml".to_owned(),
            "apiVersion: v2\nname: vector\nversion: 0.1.0\n".to_owned(),
        ),
        (
            "vector/tests/e2e.yaml".to_owned(),
            "applications:\n  vector-agent:\n    probe: true\n  vector-aggregator: {}\n".to_owned(),
        ),
        (
            "kustomize-probe/kustomization.yaml".to_owned(),
            "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n"
                .to_owned(),
        ),
        (
            "kustomize-probe/tests/e2e.yaml".to_owned(),
            "applications:\n  kustomize-probe:\n    probe: true\n".to_owned(),
        ),
    ];
    let regular_job = json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {"name": "regular", "labels": {"app": "broker"}}
    });
    fixture.helm_profiles.push((
        "vector-agent".to_owned(),
        Profile::Kind,
        vec![probe_job("vector-agent", true)],
    ));
    fixture
        .helm_profiles
        .push(("vector-agent".to_owned(), Profile::Prod, Vec::new()));
    fixture.helm_profiles.push((
        "vector-aggregator".to_owned(),
        Profile::Kind,
        vec![regular_job],
    ));
    fixture.kustomize_profiles.push((
        "kustomize-probe".to_owned(),
        Profile::Kind,
        vec![probe_job("kustomize-probe", false)],
    ));
    fixture
}

#[tokio::test]
async fn probe_contract_accepts_valid_helm_and_kustomize_probes_and_unopted_aggregator() {
    let report = probe_fixture().run().await;
    assert_eq!(report.findings, Vec::new(), "{report}");
}

#[tokio::test]
async fn probe_contract_reports_violations_and_hooked_probe_rbac() {
    let mut fixture = probe_fixture();
    let mut bad = probe_job("vector-agent", true);
    bad["metadata"]["annotations"]["helm.sh/hook"] = json!("post-install");
    fixture.helm_profiles[2] = ("vector-agent".to_owned(), Profile::Kind, vec![bad]);
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[probe-job-hooks]"))
    );

    let mut fixture = probe_fixture();
    let mut bad = probe_job("vector-agent", true);
    bad["spec"]["template"]["spec"]["containers"]
        .as_array_mut()
        .expect("containers")
        .push(json!({"name": "sidecar", "securityContext": {}}));
    fixture.helm_profiles[2] = ("vector-agent".to_owned(), Profile::Kind, vec![bad]);
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[probe-security-context]")
                && message.contains("containers[1]"))
    );

    let mut fixture = probe_fixture();
    let mut job = probe_job("vector-agent", true);
    job["spec"]["template"]["spec"]["serviceAccountName"] = json!("probe-sa");
    let sa = json!({
        "apiVersion": "v1",
        "kind": "ServiceAccount",
        "metadata": {
            "name": "probe-sa",
            "annotations": {"argocd.argoproj.io/hook": "PostSync"}
        }
    });
    fixture.helm_profiles[2] = ("vector-agent".to_owned(), Profile::Kind, vec![job, sa]);
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[probe-rbac-hook]")
                && message.contains("ServiceAccount/probe-sa"))
    );

    let mut fixture = probe_fixture();
    fixture.kustomize_profiles[0] = (
        "kustomize-probe".to_owned(),
        Profile::Kind,
        vec![json!({
            "apiVersion": "batch/v1",
            "kind": "Job",
            "metadata": {"name": "regular"}
        })],
    );
    let report = fixture.run().await;
    assert!(
        messages(&report)
            .iter()
            .any(|message| message.contains("[probe-scope]")
                && message.contains("kustomize-probe"))
    );

    let mut fixture = probe_fixture();
    let mut bad = probe_job("vector-agent", true);
    bad["metadata"]["labels"]["e2e.uplink.io/app"] = json!("other");
    bad["spec"]["selector"] = json!({"matchLabels": {"a": "b"}});
    bad["spec"]["activeDeadlineSeconds"] = json!(0);
    fixture.helm_profiles[2] = ("vector-agent".to_owned(), Profile::Kind, vec![bad]);
    let report = fixture.run().await;
    let report_messages = messages(&report);
    assert!(
        report_messages
            .iter()
            .any(|message| message.contains("[probe-job-label]"))
    );
    assert!(
        report_messages
            .iter()
            .any(|message| message.contains("[probe-job-selector]"))
    );
    assert!(
        report_messages
            .iter()
            .any(|message| message.contains("[probe-job-deadline]"))
    );
}
