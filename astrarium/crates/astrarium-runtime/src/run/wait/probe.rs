//! Generic post-sync probe wait.

use std::time::Duration;

use astrarium_kube::kube::KubeApi;
use astrarium_kube::probe;
use astrarium_kube::probe::ProbeOutcome;
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::AppSpec;
use astrarium_suite::poll::Poll;

/// Retries the generic post-sync checks until they pass or the two-minute
/// window closes.
pub(in crate::run) async fn wait_for_probe(
    kube: &dyn KubeApi,
    app: &AppSpec,
    clock: &dyn Clock,
) -> Result<ProbeOutcome, String> {
    Poll::new(clock, Duration::from_secs(120))
        .until(Duration::from_secs(2), async || {
            probe::check_app(kube, app)
                .await
                .map_err(|error| format!("post-sync checks for {} did not pass: {error}", app.name))
        })
        .await
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::run::testing;
    use astrarium_kube::probe::ProbeOutcome;
    use astrarium_test_support::{FakeClock, FakeKubeApi};

    #[tokio::test]
    async fn probe_retries_until_the_resource_exists() {
        let manifest = testing::test_manifest(
            r#"resources = [{ api_version = "v1", kind = "ConfigMap", namespace = "demo", name = "demo-config" }]"#,
        );
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new()
            .with_resource_exists(false)
            .with_resource_exists(false)
            .with_resource_exists(true);
        let clock = FakeClock::default();

        let outcome = super::wait_for_probe(&kube, app, &clock)
            .await
            .expect("probe");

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
        let manifest = testing::test_manifest(
            r#"resources = [{ api_version = "v1", kind = "ConfigMap", namespace = "demo", name = "demo-config" }]"#,
        );
        let app = manifest.app("demo").expect("app");
        let kube = FakeKubeApi::new().with_resource_exists(false);
        let clock = FakeClock::default();

        let error = super::wait_for_probe(&kube, app, &clock)
            .await
            .expect_err("probe timeout");

        assert!(error.contains("did not pass"), "{error}");
        assert!(error.contains("ConfigMap demo/demo-config"), "{error}");
        assert_eq!(clock.sleep_count(), 60);
        assert_eq!(clock.total_slept(), Duration::from_secs(120));
    }
}
