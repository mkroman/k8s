#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The centralized fakes in `astrarium-test-support` implement the public
//! Astrarium traits, so they can replace the production implementation.

use std::sync::Arc;
use std::time::Duration;

use astrarium_kube::kube::KubeApi;
use astrarium_suite::clock::Clock;
use astrarium_test_support::{FakeClock, FakeCommandRunner, FakeKubeApi};
use astrarium_toolchain::command::{CommandRunner, CommandSpec, Tool};

#[tokio::test]
async fn fake_command_runner_implements_command_runner() {
    let runner = FakeCommandRunner::new();
    runner.push_output_for("version", "v1.2.3");
    let runner: Arc<dyn CommandRunner> = Arc::new(runner);

    let output = runner
        .run(CommandSpec::new(Tool::Helm).arg("version"))
        .await
        .expect("scripted output");

    assert_eq!(output.stdout, "v1.2.3");
    assert!(output.success());
}

#[test]
fn fake_kube_api_implements_kube_api() {
    fn assert_kube_api<T: KubeApi>() {}

    assert_kube_api::<FakeKubeApi>();
    let _: &dyn KubeApi = &FakeKubeApi::new();
}

#[tokio::test]
async fn fake_clock_implements_clock() {
    let clock = Arc::new(FakeClock::default());
    let clock_trait: Arc<dyn Clock> = clock.clone();

    clock_trait.sleep(Duration::from_secs(7)).await;

    assert_eq!(clock.sleep_count(), 1);
    assert_eq!(clock.total_slept(), Duration::from_secs(7));
    assert_eq!(clock_trait.now().as_second(), 7);
}
