//! Cluster-scoped `CustomResourceDefinition` readiness wait.

use std::time::Duration;

use astrarium_kube::kube::{CUSTOM_RESOURCE_DEFINITION, KubeApi, crd_established};
use astrarium_suite::clock::Clock;
use astrarium_suite::poll::Poll;

/// Waits until every cluster-scoped `CustomResourceDefinition` is Established.
pub(in crate::run) async fn wait_for_cluster_crds(
    kube: &dyn KubeApi,
    clock: &dyn Clock,
) -> Result<(), String> {
    let poll = Poll::new(clock, Duration::from_secs(60));
    let mut pending = Vec::new();
    let established = poll
        .until_some(
            Duration::from_millis(250),
            async || -> Result<Option<()>, String> {
                let crds = kube
                    .list(CUSTOM_RESOURCE_DEFINITION, None, None)
                    .await
                    .map_err(|error| error.to_string())?;
                pending = crds
                    .iter()
                    .filter(|crd| !crd_established(crd))
                    .filter_map(|crd| crd.metadata.name.clone())
                    .collect();
                Ok(pending.is_empty().then_some(()))
            },
        )
        .await?;
    if established.is_none() {
        return Err(format!(
            "CustomResourceDefinitions did not become Established: {}",
            pending.join(", ")
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::wait_for_cluster_crds;
    use astrarium_test_support::{FakeClock, FakeKubeApi};

    #[tokio::test]
    async fn cluster_crd_wait_succeeds_when_no_crds_are_pending() {
        let kube = FakeKubeApi::new();
        let clock = FakeClock::default();

        wait_for_cluster_crds(&kube, &clock)
            .await
            .expect("no pending CRDs");

        assert_eq!(clock.sleep_count(), 0);
    }
}
