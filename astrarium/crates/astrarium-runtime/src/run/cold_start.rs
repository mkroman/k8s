//! Cold-start preparation before the suite deploys its Applications.
//!
//! The orchestration lives here; image resolution and stale probe cleanup have
//! independent responsibilities in their own leaves.

mod image;
mod stale;

use astrarium_kube::cluster::{ClusterHandle, remove_image_from_nodes, verify_containerd_config};
use astrarium_kube::kube::KubeApi;
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan::Plan;

use self::image::fresh_image;
use self::stale::clear_stale_probe_resources;
use super::error::RunError;

/// Verifies containerd settings, clears stale probes and removes cached images
/// before any Application is applied.
pub(super) async fn prepare_cold_start_apps(
    manifest: &Manifest,
    plan: &Plan,
    handle: &ClusterHandle,
    kube: &dyn KubeApi,
    clock: &dyn Clock,
) -> Result<(), RunError> {
    let mut verified_containerd = false;
    for planned in &plan.apps {
        let app = manifest
            .app(planned.name.as_str())
            .ok_or_else(|| RunError::MissingApp(planned.name.to_string()))?;
        if app.requires_containerd_config && !verified_containerd {
            verify_containerd_config(&handle.name).await?;
            verified_containerd = true;
        }
        if app.stale_probe_resources.is_some() {
            clear_stale_probe_resources(kube, app, clock).await?;
        }
        if app.requires_fresh_image {
            let image = fresh_image(manifest, app)?;
            remove_image_from_nodes(&handle.name, &image).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use astrarium_kube::cluster::ClusterHandle;
    use astrarium_kube::kube::POD;
    use astrarium_suite::plan::{Plan, PlannedApp, SelectionReason};
    use astrarium_suite::{AppName, ClusterName, Revision};
    use astrarium_test_support::{FakeClock, FakeKubeApi};

    use crate::run::testing::test_manifest;

    use super::*;

    fn plan_for(name: &str) -> Plan {
        Plan {
            base: None,
            head: Revision::new("head").expect("revision"),
            apps: vec![PlannedApp {
                name: AppName::new(name).expect("app name"),
                reason: SelectionReason::Explicit,
                wave: 0,
                requires: Vec::new(),
            }],
        }
    }

    #[tokio::test]
    async fn prepare_cold_start_apps_passes_the_clock_to_stale_cleanup() {
        let manifest = test_manifest(
            r#"stale_probe_resources = { namespace = "demo", pod_label_selectors = ["app=demo"] }"#,
        );
        let plan = plan_for("demo");
        let pod = astrarium_kube::kube::object(POD, Some("demo"), "probe-pod");
        let kube = FakeKubeApi::new()
            .with_namespace("demo")
            .push_pod_batch(vec![pod.clone()])
            .push_pod_batch(vec![pod]);
        let clock = FakeClock::default();
        let handle = ClusterHandle {
            name: ClusterName::new("astrarium-test").expect("valid cluster name"),
            kubeconfig: PathBuf::from("/tmp/kubeconfig"),
            created: true,
            work_dir: PathBuf::from("/tmp/work"),
        };

        prepare_cold_start_apps(&manifest, &plan, &handle, &kube, &clock)
            .await
            .expect("cold-start preparation");

        assert_eq!(clock.sleeps(), vec![Duration::from_secs(1)]);
    }
}
