//! Helm invocations for the in-cluster upgrade test.

use std::path::Path;
use std::time::Duration;

use astrarium_suite::manifest::Manifest;
use astrarium_toolchain::command::{CommandRunner, CommandSpec, Tool};

use super::error::UpgradeError;

/// A Helm release in the disposable rollout namespace.
pub(super) struct HelmRelease<'release> {
    runner: &'release dyn CommandRunner,
    manifest: &'release Manifest,
    kubeconfig: &'release Path,
    timeout: Duration,
    release: &'release str,
    namespace: &'release str,
}

impl<'release> HelmRelease<'release> {
    /// Binds Helm to the target cluster, namespace and release.
    pub(super) const fn new(
        runner: &'release dyn CommandRunner,
        manifest: &'release Manifest,
        kubeconfig: &'release Path,
        timeout: Duration,
        release: &'release str,
        namespace: &'release str,
    ) -> Self {
        Self {
            runner,
            manifest,
            kubeconfig,
            timeout,
            release,
            namespace,
        }
    }

    /// Installs `chart` with the baseline values in the rollout namespace.
    pub(super) async fn install(
        &self,
        chart: &str,
        values_path: &Path,
    ) -> Result<(), UpgradeError> {
        let mut args = self.release_args("install", &[self.release, chart]);
        args.push("--create-namespace".to_owned());
        args.extend(self.wait_args());
        args.extend(values_args(values_path));
        self.run(args).await
    }

    /// Upgrades the release to `chart` with the current values.
    pub(super) async fn upgrade(
        &self,
        chart: &str,
        values_path: &Path,
    ) -> Result<(), UpgradeError> {
        let mut args = self.release_args("upgrade", &[self.release, chart]);
        args.extend(self.wait_args());
        args.extend(values_args(values_path));
        self.run(args).await
    }

    /// Uninstalls the release and waits for its resources to be removed.
    pub(super) async fn uninstall(&self) -> Result<(), UpgradeError> {
        let mut args = self.release_args("uninstall", &[self.release]);
        args.extend(self.wait_args());
        self.run(args).await
    }

    /// Starts a Helm argument list for `subcommand` with the rollout namespace.
    fn release_args(&self, subcommand: &str, positional: &[&str]) -> Vec<String> {
        let mut args = Vec::with_capacity(positional.len() + 4);
        args.push(subcommand.to_owned());
        args.extend(positional.iter().map(|arg| (*arg).to_owned()));
        args.extend(["--namespace".to_owned(), self.namespace.to_owned()]);
        args
    }

    /// Returns the Helm wait flags bounded by the rollout timeout.
    fn wait_args(&self) -> [String; 3] {
        [
            "--wait".to_owned(),
            "--timeout".to_owned(),
            format!("{}s", self.timeout.as_secs()),
        ]
    }

    /// Runs Helm with `args` against the target cluster's kubeconfig.
    async fn run(&self, args: impl IntoIterator<Item = String>) -> Result<(), UpgradeError> {
        let spec = CommandSpec::with_program(Tool::Helm, &self.manifest.render.helm)
            .args(args)
            .arg("--kubeconfig")
            .arg(self.kubeconfig.display().to_string())
            .timeout(self.timeout);
        self.runner.run(spec).await?;
        Ok(())
    }
}

/// Returns the flag pair that supplies a values file.
fn values_args(values_path: &Path) -> [String; 2] {
    ["--values".to_owned(), values_path.display().to_string()]
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use astrarium_test_support::FakeCommandRunner;
    use astrarium_toolchain::command::Tool;

    use crate::upgrade::test_support;

    use super::HelmRelease;

    #[test]
    fn release_commands_preserve_helm_arguments_and_timeout() {
        let (_directory, manifest) = test_support::manifest();
        let runner = FakeCommandRunner::new();
        let release = HelmRelease::new(
            &runner,
            &manifest,
            Path::new("/tmp/kubeconfig"),
            Duration::from_secs(90),
            "demo-rollout-4e65d3fb",
            "demo-rollout-4e65d3fb",
        );
        let chart = "/tmp/charts/demo";
        let baseline = Path::new("/tmp/values-baseline.json");
        let current = Path::new("/tmp/values-current.json");

        futures::executor::block_on(async {
            release.install(chart, baseline).await.expect("install");
            release.upgrade(chart, current).await.expect("upgrade");
            release.uninstall().await.expect("uninstall");
        });

        let calls = runner.calls();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            calls[0].args,
            vec![
                "install",
                "demo-rollout-4e65d3fb",
                chart,
                "--namespace",
                "demo-rollout-4e65d3fb",
                "--create-namespace",
                "--wait",
                "--timeout",
                "90s",
                "--values",
                "/tmp/values-baseline.json",
                "--kubeconfig",
                "/tmp/kubeconfig",
            ]
        );
        assert_eq!(
            calls[1].args,
            vec![
                "upgrade",
                "demo-rollout-4e65d3fb",
                chart,
                "--namespace",
                "demo-rollout-4e65d3fb",
                "--wait",
                "--timeout",
                "90s",
                "--values",
                "/tmp/values-current.json",
                "--kubeconfig",
                "/tmp/kubeconfig",
            ]
        );
        assert_eq!(
            calls[2].args,
            vec![
                "uninstall",
                "demo-rollout-4e65d3fb",
                "--namespace",
                "demo-rollout-4e65d3fb",
                "--wait",
                "--timeout",
                "90s",
                "--kubeconfig",
                "/tmp/kubeconfig",
            ]
        );
        for call in &calls {
            assert_eq!(call.tool(), Some(Tool::Helm));
            assert_eq!(call.program, manifest.render.helm);
            assert_eq!(call.timeout, Some(Duration::from_secs(90)));
        }
    }
}
