//! Application, CRD and probe waits for the suite orchestrator.

use std::time::Duration;

use tracing::warn;

use astrarium_kube::argocd::ApplicationStatus;
use astrarium_kube::kube::{
    APPLICATION, CUSTOM_RESOURCE_DEFINITION, KubeApi, KubeError, POD, ResourceKey, crd_established,
};
use astrarium_kube::probe::{ProbeOutcome, check_app};
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::AppSpec;
use astrarium_suite::poll::Poll;

/// Waits until an Application reports the expected revision as Synced and
/// Healthy.
///
/// A terminal sync failure is returned as soon as the app's retry budget is
/// exhausted. A healthy app that reports a different revision gets a separate
/// 30-second window so a stale status does not hide the revision race.
pub(super) async fn wait_for_application(
    kube: &dyn KubeApi,
    argocd_namespace: &str,
    app: &AppSpec,
    expected_revision: &str,
    timeout: Duration,
    fast_fail: bool,
    clock: &dyn Clock,
) -> Result<(), String> {
    let poll = Poll::new(clock, timeout);
    let mut revision_poll: Option<Poll<'_>> = None;

    // The loop keeps a separate revision window and propagates Kubernetes API
    // errors immediately; `Poll::until` would retry those errors.
    loop {
        if poll.expired() {
            return Err(format!(
                "Application {} did not become Synced and Healthy within {timeout:?}",
                app.name
            ));
        }

        if fast_fail
            && let Some(message) = fatal_pod(kube, app)
                .await
                .map_err(|error| error.to_string())?
        {
            return Err(message);
        }

        let key = ResourceKey::namespaced(APPLICATION, argocd_namespace, app.name.as_str());
        let object = kube.get(key).await.map_err(|error| error.to_string())?;
        if let Some(object) = object {
            let status: ApplicationStatus = object
                .data
                .get("status")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|error| format!("invalid Application status: {error}"))?
                .unwrap_or_default();
            let health = status
                .health
                .as_ref()
                .and_then(|health| health.status.as_deref())
                .unwrap_or("Unknown");
            let sync = status
                .sync
                .as_ref()
                .and_then(|sync| sync.status.as_deref())
                .unwrap_or("Unknown");
            let operation = status.operation_state.as_ref();
            let phase = operation.map_or("", |operation| operation.phase.as_str());
            let message = operation
                .and_then(|operation| operation.message.as_deref())
                .unwrap_or("no message");

            match phase {
                "Failed" | "Error" => {
                    let retry_count = operation.map_or(0, |operation| operation.retry_count);
                    let retry_limit = i64::from(app.sync_policy.retry_limit);
                    if retry_limit < 0 || retry_count < retry_limit {
                        warn!(
                            app = %app.name,
                            retry_count,
                            retry_limit,
                            "sync attempt failed; waiting for the retry budget"
                        );
                    } else {
                        return Err(format!(
                            "Application {} sync operation {phase}: {message}",
                            app.name
                        ));
                    }
                }
                "Running" | "Terminating" => {}
                _ => {
                    if health == "Healthy" && sync == "Synced" {
                        let revision = status
                            .sync
                            .as_ref()
                            .and_then(|sync| sync.revision.as_deref())
                            .unwrap_or("");
                        if revision == expected_revision {
                            return Ok(());
                        }
                        let revision_poll = revision_poll
                            .get_or_insert_with(|| Poll::new(clock, Duration::from_secs(30)));
                        if revision_poll.expired() {
                            return Err(format!(
                                "Application {} synced revision {revision:?}, expected {expected_revision:?}",
                                app.name
                            ));
                        }
                    }
                }
            }
        }

        poll.sleep(Duration::from_secs(1)).await;
    }
}

/// Returns a fatal crash-loop message for the app's pods, if any.
async fn fatal_pod(kube: &dyn KubeApi, app: &AppSpec) -> Result<Option<String>, KubeError> {
    let pods = kube
        .list(POD, Some(app.namespace.to_string()), None)
        .await?;
    for pod in pods {
        let name = pod.metadata.name.as_deref().unwrap_or("<unknown>");
        let Some(containers) = pod
            .data
            .pointer("/status/containerStatuses")
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };
        for container in containers {
            let restarts = container
                .get("restartCount")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            let reason = container
                .pointer("/state/waiting/reason")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if restarts >= 3 && reason == "CrashLoopBackOff" {
                let container_name = container
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("<unknown>");
                return Ok(Some(format!(
                    "pod {}/{} container {container_name} is in CrashLoopBackOff after {restarts} restarts",
                    app.namespace, name
                )));
            }
        }
    }
    Ok(None)
}

/// Waits until every cluster-scoped `CustomResourceDefinition` is Established.
pub(super) async fn wait_for_cluster_crds(
    kube: &dyn KubeApi,
    clock: &dyn Clock,
) -> Result<(), String> {
    let poll = Poll::new(clock, Duration::from_secs(60));
    // Kubernetes API errors propagate immediately; `Poll::until` would retry
    // them until the deadline.
    loop {
        let crds = kube
            .list(CUSTOM_RESOURCE_DEFINITION, None, None)
            .await
            .map_err(|error| error.to_string())?;
        let pending: Vec<String> = crds
            .iter()
            .filter(|crd| !crd_established(crd))
            .filter_map(|crd| crd.metadata.name.clone())
            .collect();
        if pending.is_empty() {
            return Ok(());
        }
        if poll.expired() {
            return Err(format!(
                "CustomResourceDefinitions did not become Established: {}",
                pending.join(", ")
            ));
        }
        poll.sleep(Duration::from_millis(250)).await;
    }
}

/// Retries the generic post-sync checks until they pass or the two-minute
/// window closes.
pub(super) async fn wait_for_probe(
    kube: &dyn KubeApi,
    app: &AppSpec,
    clock: &dyn Clock,
) -> Result<ProbeOutcome, String> {
    Poll::new(clock, Duration::from_secs(120))
        .until(Duration::from_secs(2), async || {
            check_app(kube, app)
                .await
                .map_err(|error| format!("post-sync checks for {} did not pass: {error}", app.name))
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::testing::{failed, healthy, test_manifest};
    use astrarium_test_support::{FakeClock, FakeKubeApi};

    #[tokio::test]
    async fn application_wait_succeeds_on_healthy_synced_revision() {
        let manifest = test_manifest("");
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new().with_application_status(healthy("1.2.3"));
        let clock = FakeClock::default();

        let result = wait_for_application(
            &kube,
            "argocd",
            app,
            "1.2.3",
            Duration::from_secs(10),
            false,
            &clock,
        )
        .await;

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(clock.sleep_count(), 0);
        assert_eq!(kube.application_gets(), 1);
    }

    #[tokio::test]
    async fn application_wait_retries_while_the_budget_lasts() {
        let manifest = test_manifest("sync_policy = { retry_limit = 2 }");
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new()
            .with_application_status(failed(0, "first attempt"))
            .with_application_status(failed(1, "second attempt"))
            .with_application_status(healthy("1.2.3"));
        let clock = FakeClock::default();

        let result = wait_for_application(
            &kube,
            "argocd",
            app,
            "1.2.3",
            Duration::from_secs(10),
            false,
            &clock,
        )
        .await;

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(
            clock.sleeps(),
            vec![Duration::from_secs(1), Duration::from_secs(1)]
        );
        assert_eq!(kube.application_gets(), 3);
    }

    #[tokio::test]
    async fn application_wait_reports_the_final_failed_sync() {
        let manifest = test_manifest("sync_policy = { retry_limit = 0 }");
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new().with_application_status(failed(0, "boom"));
        let clock = FakeClock::default();

        let error = wait_for_application(
            &kube,
            "argocd",
            app,
            "1.2.3",
            Duration::from_secs(10),
            false,
            &clock,
        )
        .await
        .expect_err("failed sync");

        assert!(error.contains("sync operation Failed: boom"), "{error}");
        assert_eq!(clock.sleeps().len(), 0);
    }

    #[tokio::test]
    async fn application_wait_times_out_on_a_revision_mismatch() {
        let manifest = test_manifest("");
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new().with_application_status(healthy("old-revision"));
        let clock = FakeClock::default();

        let error = wait_for_application(
            &kube,
            "argocd",
            app,
            "new-revision",
            Duration::from_secs(120),
            false,
            &clock,
        )
        .await
        .expect_err("revision mismatch");

        assert!(error.contains("old-revision"), "{error}");
        assert!(error.contains("new-revision"), "{error}");
        assert_eq!(clock.sleep_count(), 30);
        assert_eq!(clock.total_slept(), Duration::from_secs(30));
    }

    #[tokio::test]
    async fn application_wait_fails_fast_on_crash_loop_back_off() {
        let manifest = test_manifest("");
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new().with_pod("demo", "demo-abc", 3, Some("CrashLoopBackOff"));
        let clock = FakeClock::default();

        let error = wait_for_application(
            &kube,
            "argocd",
            app,
            "1.2.3",
            Duration::from_secs(10),
            true,
            &clock,
        )
        .await
        .expect_err("fatal pod");

        assert!(
            error.contains("CrashLoopBackOff after 3 restarts"),
            "{error}"
        );
        assert_eq!(kube.application_gets(), 0);
    }

    #[tokio::test]
    async fn fatal_pod_requires_three_restarts_and_crash_loop_back_off() {
        let manifest = test_manifest("");
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new()
            .with_pod("demo", "two-restarts", 2, Some("CrashLoopBackOff"))
            .with_pod("demo", "other-reason", 3, Some("ImagePullBackOff"));

        assert_eq!(fatal_pod(&kube, app).await.expect("fatal pod"), None);
    }

    #[tokio::test]
    async fn probe_retries_until_the_resource_exists() {
        let manifest = test_manifest(
            r#"resources = [{ api_version = "v1", kind = "ConfigMap", namespace = "demo", name = "demo-config" }]"#,
        );
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new()
            .with_resource_exists(false)
            .with_resource_exists(false)
            .with_resource_exists(true);
        let clock = FakeClock::default();

        let outcome = wait_for_probe(&kube, app, &clock).await.expect("probe");

        assert_eq!(
            outcome,
            ProbeOutcome {
                resources_checked: 1,
                jobs_checked: 0,
            }
        );
        assert_eq!(
            clock.sleeps(),
            vec![Duration::from_secs(2), Duration::from_secs(2)]
        );
        assert_eq!(kube.object_gets(), 3);
    }

    #[tokio::test]
    async fn probe_fails_after_the_two_minute_window() {
        let manifest = test_manifest(
            r#"resources = [{ api_version = "v1", kind = "ConfigMap", namespace = "demo", name = "demo-config" }]"#,
        );
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new().with_resource_exists(false);
        let clock = FakeClock::default();

        let error = wait_for_probe(&kube, app, &clock)
            .await
            .expect_err("probe timeout");

        assert!(error.contains("did not pass"), "{error}");
        assert!(error.contains("ConfigMap demo/demo-config"), "{error}");
        assert_eq!(clock.sleep_count(), 60);
        assert_eq!(clock.total_slept(), Duration::from_secs(120));
    }
}
