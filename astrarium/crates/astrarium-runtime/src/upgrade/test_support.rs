//! Fixtures shared by the upgrade module tests.

use std::path::Path;
use std::sync::Arc;

use astrarium_kube::kube::{PERSISTENT_VOLUME_CLAIM, POD};
use astrarium_suite::manifest::Manifest;
use astrarium_test_support::{FakeClock, FakeCommandRunner, FakeKubeApi};
use astrarium_toolchain::command::CommandRunner;

use super::error::UpgradeError;
use super::rollout::{Rollout, UpgradeOutcome, perform_upgrade};

const MANIFEST: &str = r#"
[project]
name = "test"
root = "."

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []

[[projects]]
name = "demo"
destinations = [{ namespace = "demo" }]

[[namespaces]]
name = "demo"

[[apps]]
name = "demo"
namespace = "demo"
project = "demo"
source = "demo"
upgrade = { from_values = ["values-upgrade-from.yaml"], container = "app", data_path = "/data", timeout_seconds = 1 }
"#;

/// Builds a one-app manifest whose source renders with a previous tag.
pub(super) fn manifest() -> (tempfile::TempDir, Manifest) {
    let directory = tempfile::tempdir().expect("temp dir");
    let chart = directory.path().join("demo");
    std::fs::create_dir_all(&chart).expect("chart dir");
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: demo\nversion: 0.1.0\n",
    )
    .expect("chart metadata");
    std::fs::write(
        chart.join("values-upgrade-from.yaml"),
        "image:\n  tag: previous\n",
    )
    .expect("baseline values");
    let manifest = Manifest::from_toml_str(MANIFEST, directory.path()).expect("manifest");
    (directory, manifest)
}

/// Builds a running pod with the restricted security profile.
pub(super) fn pod(uid: &str, ready: bool) -> kube::core::DynamicObject {
    let mut pod = astrarium_kube::kube::object(POD, Some("demo-rollout"), "demo-rollout-0");
    pod.metadata.uid = Some(uid.to_owned());
    pod.data = serde_json::json!({
        "spec": {
            "automountServiceAccountToken": false,
            "securityContext": {
                "runAsNonRoot": true,
                "seccompProfile": {"type": "RuntimeDefault"},
            },
            "containers": [{
                "name": "app",
                "securityContext": {
                    "readOnlyRootFilesystem": true,
                    "allowPrivilegeEscalation": false,
                    "capabilities": {"drop": ["ALL"]},
                },
            }],
        },
        "status": {
            "phase": "Running",
            "conditions": [{"type": "Ready", "status": if ready { "True" } else { "False" }}],
        },
    });
    pod
}

/// Builds a `PersistentVolumeClaim` with the given identity and phase.
pub(super) fn pvc(name: &str, uid: &str, phase: &str) -> kube::core::DynamicObject {
    let mut pvc = astrarium_kube::kube::object(PERSISTENT_VOLUME_CLAIM, Some("demo-rollout"), name);
    pvc.metadata.uid = Some(uid.to_owned());
    pvc.data = serde_json::json!({"status": {"phase": phase}});
    pvc
}

/// Builds a fake with queued pod and PVC batches.
pub(super) fn fake_kube(
    pods: Vec<Vec<kube::core::DynamicObject>>,
    pvcs: Vec<Vec<kube::core::DynamicObject>>,
) -> FakeKubeApi {
    let mut kube = FakeKubeApi::new();
    for batch in pods {
        kube = kube.push_pod_batch(batch);
    }
    for batch in pvcs {
        kube = kube.push_pvc_batch(batch);
    }
    kube
}

/// Runs the rollout for the fixture's app against `kube`.
pub(super) fn run_upgrade(
    manifest: &Manifest,
    kube: &FakeKubeApi,
) -> Result<UpgradeOutcome, UpgradeError> {
    let app = manifest.app("demo").expect("app");
    let upgrade = app.upgrade.as_ref().expect("upgrade");
    let runner: Arc<dyn CommandRunner> = Arc::new(FakeCommandRunner::new());
    let clock = FakeClock::default();
    futures::executor::block_on(perform_upgrade(Rollout {
        manifest,
        app,
        upgrade,
        kube,
        kubeconfig: Path::new("/tmp/kubeconfig"),
        runner,
        clock: &clock,
        run_id: "run-1",
    }))
}
