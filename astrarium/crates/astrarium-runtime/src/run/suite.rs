//! Suite run pipeline.

use std::collections::BTreeMap;
use std::sync::Arc;

use tracing::warn;

use astrarium_render::RenderedApp;
use astrarium_suite::clock::Clock;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan::Plan;
use astrarium_toolchain::command::CommandRunner;

use crate::images::{self, ImageOperations, ProductionImages};

use super::environment;
use super::environment::Environment;
use super::error::RunError;
use super::failure::FailureContext;
use super::options::RunOptions;
use super::report::RunReport;

/// Runs the selected suite.
///
/// # Errors
///
/// Returns [`RunError`] when the cluster, Argo CD installation, rendering,
/// Argo CD resources, an app wait, or a probe fails. The cluster is kept on
/// failure so diagnostics can be inspected.
pub async fn run_suite(
    manifest: &Manifest,
    plan: &Plan,
    options: RunOptions,
    runner: Arc<dyn CommandRunner>,
    clock: Arc<dyn Clock>,
) -> Result<RunReport, RunError> {
    if images_enabled(manifest, &options) {
        let preflight = manifest.cluster.preflight_images;
        let prepull = manifest.cluster.prepull_host_images;
        if manifest.registry.enabled {
            let operations = ProductionImages::new(preflight, prepull)?;
            return run_suite_with_operations(
                manifest,
                plan,
                options,
                runner,
                clock,
                Some(&operations),
            )
            .await;
        }
    }
    run_suite_with_operations(manifest, plan, options, runner, clock, None).await
}

const fn images_enabled(manifest: &Manifest, options: &RunOptions) -> bool {
    !options.skip_image_preflight
        && (manifest.cluster.preflight_images || manifest.cluster.prepull_host_images)
}

async fn run_suite_with_operations(
    manifest: &Manifest,
    plan: &Plan,
    options: RunOptions,
    runner: Arc<dyn CommandRunner>,
    clock: Arc<dyn Clock>,
    operations: Option<&dyn ImageOperations>,
) -> Result<RunReport, RunError> {
    let preflight = manifest.cluster.preflight_images && !options.skip_image_preflight;
    let prepull = manifest.cluster.prepull_host_images && !options.skip_image_preflight;
    if preflight || prepull {
        if manifest.registry.enabled {
            let operations = operations.ok_or_else(|| {
                RunError::Config("internal error: image operations were not configured".to_owned())
            })?;
            images::run_phase(
                manifest,
                plan,
                runner.clone(),
                preflight,
                prepull,
                operations,
            )
            .await?;
        } else {
            images::log_registry_disabled(preflight, prepull);
        }
    }

    let root = manifest.project.root.clone();
    let cluster_name = manifest.cluster.name.clone();
    let work_dir = root.join(".astrarium/clusters").join(cluster_name.as_str());

    let Environment {
        cluster,
        handle,
        kube,
    } = environment::create_environment(
        manifest,
        plan,
        &options,
        runner.clone(),
        clock.as_ref(),
        &work_dir,
    )
    .await?;

    let (rendered, served) =
        super::render::render_and_serve(manifest, plan, &work_dir, runner).await?;

    if let Err(error) =
        super::apply::apply_namespaces_and_projects(manifest, plan, &kube, &served.url).await
    {
        served.shutdown();
        warn!(%error, "applying Argo CD namespaces and projects failed; keeping the cluster");
        return Err(error);
    }

    let failure = FailureContext {
        kube: &kube,
        manifest,
        plan,
        run_id: &options.run_id,
        cluster: &handle,
        repository: &served,
    };

    let rendered_by_name: BTreeMap<&str, &RenderedApp> = rendered
        .iter()
        .map(|rendered| (rendered.app.as_str(), rendered))
        .collect();
    let mut results = Vec::with_capacity(plan.apps.len());
    for planned in &plan.apps {
        let app = manifest
            .app(planned.name.as_str())
            .ok_or_else(|| RunError::MissingApp(planned.name.to_string()))?;
        let rendered = rendered_by_name
            .get(app.name.as_str())
            .ok_or_else(|| RunError::MissingChart(app.name.clone()))?;
        let result = super::app::run_app(
            &failure,
            app,
            rendered,
            &results,
            &options.run_id,
            options.fast_fail,
            clock.as_ref(),
        )
        .await?;
        results.push(result);
    }

    served.shutdown();
    cluster
        .cleanup(&handle, options.cluster.keeps_cluster())
        .await?;

    Ok(RunReport {
        cluster: handle.name,
        apps: results,
        kept_cluster: options.cluster.keeps_cluster() || !handle.created,
        diagnostics: None,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;

    use astrarium_kube::cluster::ClusterError;
    use astrarium_suite::manifest::Manifest;
    use astrarium_suite::plan::{Plan, PlannedApp, SelectionReason};
    use astrarium_suite::{AppName, Revision};
    use astrarium_test_support::{FakeClock, FakeCommandRunner};
    use astrarium_toolchain::command::Tool;

    use crate::images::{ImageOperations, MirrorError, ResolvedImage};
    use crate::run::{ClusterMode, RunError};

    use super::{RunOptions, run_suite_with_operations};

    #[derive(Debug, Default)]
    struct FakeImageOperations {
        events: Mutex<Vec<String>>,
        fail_check: bool,
        fail_prepull: bool,
    }

    #[async_trait]
    impl ImageOperations for FakeImageOperations {
        async fn check_manifest(&self, target: &ResolvedImage) -> Result<(), MirrorError> {
            self.events
                .lock()
                .expect("state")
                .push(format!("check:{}", target.image));
            if self.fail_check {
                Err(MirrorError::NotFound)
            } else {
                Ok(())
            }
        }

        async fn prepull(&self, target: &ResolvedImage) -> Result<(), ClusterError> {
            self.events
                .lock()
                .expect("state")
                .push(format!("prepull:{}", target.image));
            if self.fail_prepull {
                Err(ClusterError::Image("pull failed".to_owned()))
            } else {
                Ok(())
            }
        }
    }

    fn empty_plan() -> Plan {
        Plan {
            base: None,
            head: Revision::new("head").expect("revision"),
            apps: Vec::new(),
        }
    }

    fn app_plan(name: &str) -> Plan {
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

    fn manifest_source(
        preflight: bool,
        prepull: bool,
        kind_config: Option<&str>,
        app: bool,
    ) -> String {
        let kind_config_line =
            kind_config.map_or_else(String::new, |path| format!("kind_config = {path:?}\n"));
        let mirror_line = if preflight || prepull {
            "mirrors = [{ upstream = \"docker.io\", endpoint = \"https://registry.example.com/v2/docker.io\", override_path = true, fallback = false }]"
        } else {
            "mirrors = []"
        };
        let app_section = if app {
            r#"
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
renderer = "kustomize"
"#
        } else {
            ""
        };
        format!(
            r#"
[project]
name = "test"
root = "."

[cluster]
name = "astrarium-test"
{kind_config_line}preflight_images = {preflight}
prepull_host_images = {prepull}

[telemetry]
enabled = false

[registry]
enabled = true
host = "192.0.2.10"
{mirror_line}
{app_section}
"#
        )
    }

    fn options(skip_image_preflight: bool) -> RunOptions {
        RunOptions {
            cluster: ClusterMode::Ephemeral,
            fast_fail: false,
            skip_image_preflight,
            run_id: "run-1".to_owned(),
        }
    }

    fn deployment_yaml(image: &str) -> String {
        format!(
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: demo\nspec:\n  template:\n    spec:\n      containers:\n        - name: app\n          image: {image}\n"
        )
    }

    fn has_kind_call(runner: &FakeCommandRunner) -> bool {
        runner.calls().iter().any(|call| {
            call.tool() == Some(Tool::Kind)
                || call.program == "kind"
                || call
                    .args
                    .first()
                    .is_some_and(|arg| arg == "get" || arg == "create")
        })
    }

    #[tokio::test]
    async fn image_preflight_failure_returns_before_cluster_creation() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(directory.path().join("demo")).expect("app dir");
        let manifest =
            Manifest::from_toml_str(&manifest_source(true, false, None, true), directory.path())
                .expect("manifest");
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_output_for("build", deployment_yaml("docker.io/library/missing:1"));
        let operations = FakeImageOperations {
            fail_check: true,
            ..FakeImageOperations::default()
        };
        let clock: Arc<dyn astrarium_suite::clock::Clock> = Arc::new(FakeClock::default());
        let error = run_suite_with_operations(
            &manifest,
            &app_plan("demo"),
            options(false),
            runner.clone(),
            clock,
            Some(&operations),
        )
        .await
        .expect_err("preflight failed");
        assert!(matches!(error, RunError::ImagePreflight { count: 1, .. }));
        assert!(!has_kind_call(&runner), "{:?}", runner.calls());
        assert_eq!(runner.call_count(), 1);
        assert_eq!(
            *operations.events.lock().expect("state"),
            vec!["check:docker.io/library/missing:1".to_owned()]
        );
    }

    #[tokio::test]
    async fn host_prepull_failure_returns_before_cluster_creation() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            directory.path().join("kind.yaml"),
            "kind: Cluster\napiVersion: kind.x-k8s.io/v1alpha4\nnodes:\n  - role: control-plane\n    image: kindest/node:v1\n",
        )
        .expect("kind config");
        let manifest = Manifest::from_toml_str(
            &manifest_source(false, true, Some("kind.yaml"), false),
            directory.path(),
        )
        .expect("manifest");
        let runner = Arc::new(FakeCommandRunner::new());
        let operations = FakeImageOperations {
            fail_prepull: true,
            ..FakeImageOperations::default()
        };
        let clock: Arc<dyn astrarium_suite::clock::Clock> = Arc::new(FakeClock::default());
        let error = run_suite_with_operations(
            &manifest,
            &empty_plan(),
            options(false),
            runner.clone(),
            clock,
            Some(&operations),
        )
        .await
        .expect_err("prepull failed");
        assert!(matches!(error, RunError::ImagePrepull { count: 1, .. }));
        assert_eq!(runner.call_count(), 0);
        assert_eq!(
            *operations.events.lock().expect("state"),
            vec!["prepull:kindest/node:v1".to_owned()]
        );
    }

    #[tokio::test]
    async fn prepull_without_explicit_node_images_fails_before_cluster_creation() {
        let directory = tempfile::tempdir().expect("tempdir");
        let manifest =
            Manifest::from_toml_str(&manifest_source(false, true, None, false), directory.path())
                .expect("manifest");
        let runner = Arc::new(FakeCommandRunner::new());
        let operations = FakeImageOperations::default();
        let clock: Arc<dyn astrarium_suite::clock::Clock> = Arc::new(FakeClock::default());
        let error = run_suite_with_operations(
            &manifest,
            &empty_plan(),
            options(false),
            runner.clone(),
            clock,
            Some(&operations),
        )
        .await
        .expect_err("prepull needs explicit node images");
        assert!(matches!(error, RunError::Config(_)), "{error:?}");
        assert!(
            error
                .to_string()
                .contains("complete explicit kind node images")
        );
        assert_eq!(runner.call_count(), 0);
        assert!(operations.events.lock().expect("state").is_empty());
    }

    #[tokio::test]
    async fn disabled_and_skipped_image_phases_reach_cluster_creation() {
        for (preflight, prepull, skip) in [(false, false, false), (true, true, true)] {
            let directory = tempfile::tempdir().expect("tempdir");
            std::fs::create_dir_all(directory.path().join("demo")).expect("app dir");
            let manifest = Manifest::from_toml_str(
                &manifest_source(preflight, prepull, None, true),
                directory.path(),
            )
            .expect("manifest");
            let runner = Arc::new(FakeCommandRunner::new());
            let operations = FakeImageOperations {
                fail_check: true,
                fail_prepull: true,
                ..FakeImageOperations::default()
            };
            let clock: Arc<dyn astrarium_suite::clock::Clock> = Arc::new(FakeClock::default());
            let error = run_suite_with_operations(
                &manifest,
                &app_plan("demo"),
                options(skip),
                runner.clone(),
                clock,
                Some(&operations),
            )
            .await
            .expect_err("cluster creation proceeds without a kubeconfig");
            assert!(
                !matches!(
                    error,
                    RunError::ImagePreflight { .. } | RunError::ImagePrepull { .. }
                ),
                "image phase must be skipped: {error:?}"
            );
            assert!(operations.events.lock().expect("state").is_empty());
            assert!(has_kind_call(&runner), "{:?}", runner.calls());
        }
    }
}
