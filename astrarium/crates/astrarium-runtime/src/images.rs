//! Internal image preflight and host image pre-pull operations.
//!
//! When enabled on the cluster config, the run pipeline renders the selected
//! apps before creating a kind cluster, verifies every container image exists
//! in the configured registry mirrors, and optionally pre-pulls explicit kind
//! node images through the same mirrors with the Docker API.

mod collect;
mod mirror;
mod prepull;
mod reference;

use std::fmt;

use async_trait::async_trait;
use tracing::{info, warn};

use astrarium_kube::cluster::{
    ClusterError, DockerHostImageBackend, HostImagePullOptions, RegistryCredentials,
    prepull_host_image,
};
use astrarium_suite::manifest::{HOST_PLACEHOLDER, Manifest};
use astrarium_suite::plan::Plan;
use astrarium_toolchain::command::CommandRunner;

use crate::run::RunError;

pub(crate) use self::mirror::MirrorError;
use self::mirror::{HttpManifestClient, MirrorRetryPolicy};
use self::reference::Mirror;
pub(crate) use self::reference::ResolvedImage;

/// The boundary for manifest preflight checks and host image pre-pulls.
///
/// Production uses [`ProductionImages`]; tests use an in-memory fake so no
/// network or Docker daemon is required.
#[async_trait]
pub(crate) trait ImageOperations: Send + Sync + fmt::Debug {
    /// Verifies that one resolved image manifest exists.
    ///
    /// # Errors
    ///
    /// Returns [`MirrorError`] when the manifest is missing or unreachable.
    async fn check_manifest(&self, target: &ResolvedImage) -> Result<(), MirrorError>;

    /// Pulls one resolved host image through its mirror and tags it back to
    /// the original reference.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError`] when the pull, tag or inspect fails.
    async fn prepull(&self, target: &ResolvedImage) -> Result<(), ClusterError>;
}

/// Production image operations backed by `reqwest` and `bollard`.
pub(crate) struct ProductionImages {
    credentials: RegistryCredentials,
    manifest_client: Option<HttpManifestClient>,
    host_images: Option<DockerHostImageBackend>,
    prepull_options: HostImagePullOptions,
}

impl fmt::Debug for ProductionImages {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProductionImages")
            .field("credentials", &self.credentials)
            .field("preflight", &self.manifest_client.is_some())
            .field("prepull", &self.host_images.is_some())
            .finish_non_exhaustive()
    }
}

impl ProductionImages {
    /// Builds only the clients needed for the enabled operations.
    ///
    /// # Errors
    ///
    /// Returns [`RunError::Config`] when registry credentials or the HTTP
    /// client are invalid, and [`RunError::Cluster`] when the Docker client
    /// cannot be constructed for host pre-pulling.
    pub(crate) fn new(preflight: bool, prepull: bool) -> Result<Self, RunError> {
        let credentials = RegistryCredentials::from_env()
            .map_err(|error| RunError::Config(format!("invalid registry credentials: {error}")))?;
        let manifest_client = if preflight {
            Some(
                HttpManifestClient::new(credentials.clone(), MirrorRetryPolicy::default())
                    .map_err(|error| {
                        RunError::Config(format!("image preflight HTTP client: {error}"))
                    })?,
            )
        } else {
            None
        };
        let host_images = if prepull {
            Some(DockerHostImageBackend::new()?)
        } else {
            None
        };
        Ok(Self {
            credentials,
            manifest_client,
            host_images,
            prepull_options: HostImagePullOptions::default(),
        })
    }
}

#[async_trait]
impl ImageOperations for ProductionImages {
    async fn check_manifest(&self, target: &ResolvedImage) -> Result<(), MirrorError> {
        self.manifest_client
            .as_ref()
            .ok_or_else(|| {
                MirrorError::Config("manifest preflight client is not configured".to_owned())
            })?
            .check_manifest(target)
            .await
    }

    async fn prepull(&self, target: &ResolvedImage) -> Result<(), ClusterError> {
        let backend = self.host_images.as_ref().ok_or_else(|| {
            ClusterError::Image("host image Docker backend is not configured".to_owned())
        })?;
        let mirror_reference = target
            .mirror_reference
            .as_ref()
            .map_err(|error| ClusterError::Image(error.clone()))?;
        let auth = self
            .credentials
            .for_url(&target.endpoint)
            .or_else(|| self.credentials.for_host(&target.upstream));
        prepull_host_image(
            backend,
            mirror_reference,
            &target.image,
            auth,
            self.prepull_options,
        )
        .await
    }
}

/// Logs that image operations were skipped because registry mirrors are off.
pub(crate) fn log_registry_disabled(preflight: bool, prepull: bool) {
    if preflight {
        info!("image preflight skipped: registry mirrors are disabled");
    }
    if prepull {
        info!("host image pre-pull skipped: registry mirrors are disabled");
    }
}

/// Runs the enabled image preflight and host pre-pull phase.
///
/// This runs before kind cluster creation. Mirror preflight covers the selected
/// apps' current and upgrade-baseline images plus explicit node images, and
/// host pre-pull covers explicit kind node images only.
///
/// # Errors
///
/// Returns [`RunError::ImagePreflight`] when rendered images fail mirror
/// checks, [`RunError::ImagePrepull`] when a host image cannot be pre-pulled,
/// and existing render/manifest/configuration errors when collection fails.
pub(crate) async fn run_phase(
    manifest: &Manifest,
    plan: &Plan,
    runner: std::sync::Arc<dyn CommandRunner>,
    preflight: bool,
    prepull: bool,
    operations: &dyn ImageOperations,
) -> Result<(), RunError> {
    if !preflight && !prepull {
        return Ok(());
    }
    if !manifest.registry.enabled {
        log_registry_disabled(preflight, prepull);
        return Ok(());
    }
    let mirrors = expanded_mirrors(manifest)?;
    let node_images = collect::collect_node_images(manifest)?;
    if prepull && !node_images.complete {
        return Err(RunError::Config(
            "cluster.prepull_host_images requires complete explicit kind node images: set cluster.node_image or an image on every node in cluster.kind_config"
                .to_owned(),
        ));
    }
    if preflight && !node_images.complete {
        warn!(
            missing_nodes = node_images.missing_nodes,
            "image preflight is enabled without complete explicit kind node images; kind's default node image will not be checked"
        );
    }

    if preflight {
        let app_images = collect::collect_app_images(manifest, plan, runner).await?;
        let mut images = node_images.images.clone();
        images.extend(app_images);
        mirror::check_images(&images, &mirrors, operations).await?;
    }
    if prepull {
        prepull::prepull_host_images(&node_images.images, &mirrors, operations).await?;
    }
    Ok(())
}

fn expanded_mirrors(manifest: &Manifest) -> Result<Vec<Mirror>, RunError> {
    let needs_host = manifest
        .registry
        .mirrors
        .iter()
        .any(|mirror| mirror.endpoint.contains(HOST_PLACEHOLDER));
    let host = if needs_host {
        Some(astrarium_kube::cluster::resolve_registry_host(
            &manifest.registry.host,
        )?)
    } else {
        None
    };
    reference::expand_mirrors(&manifest.registry.mirrors, host.as_deref()).map_err(|message| {
        RunError::Config(format!("invalid registry mirror configuration: {message}"))
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use astrarium_suite::Revision;
    use astrarium_suite::manifest::Manifest;
    use astrarium_suite::plan::Plan;
    use astrarium_test_support::FakeCommandRunner;

    use super::*;

    #[derive(Debug, Default)]
    struct FakeOperations {
        events: Mutex<Vec<String>>,
        fail_check: Option<String>,
        fail_prepull: Option<String>,
    }

    #[async_trait]
    impl ImageOperations for FakeOperations {
        async fn check_manifest(&self, target: &ResolvedImage) -> Result<(), MirrorError> {
            self.events
                .lock()
                .expect("state")
                .push(format!("check:{}", target.image));
            if self.fail_check.as_deref() == Some(target.image.as_str()) {
                Err(MirrorError::NotFound)
            } else {
                Ok(())
            }
        }

        async fn prepull(&self, target: &ResolvedImage) -> Result<(), ClusterError> {
            let mirror_reference = target
                .mirror_reference
                .as_ref()
                .map_err(|error| ClusterError::Image(error.clone()));
            match mirror_reference {
                Ok(mirror_reference) => {
                    self.events
                        .lock()
                        .expect("state")
                        .push(format!("prepull:{}:{mirror_reference}", target.image));
                }
                Err(error) => return Err(error),
            }
            if self.fail_prepull.as_deref() == Some(target.image.as_str()) {
                Err(ClusterError::Image("pull failed".to_owned()))
            } else {
                Ok(())
            }
        }
    }

    fn fixture(enabled: bool, preflight: bool, prepull: bool) -> (tempfile::TempDir, Manifest) {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            directory.path().join("kind.yaml"),
            "kind: Cluster\napiVersion: kind.x-k8s.io/v1alpha4\nnodes:\n  - role: control-plane\n    image: kindest/node:v1\n",
        )
        .expect("kind config");
        let source = format!(
            r#"
[project]
name = "test"
root = "."

[cluster]
kind_config = "kind.yaml"
preflight_images = {preflight}
prepull_host_images = {prepull}

[telemetry]
enabled = false

[registry]
enabled = {enabled}
mirrors = [{{ upstream = "docker.io", endpoint = "https://registry.example.com/v2/docker.io", override_path = true, fallback = false }}]
"#
        );
        let manifest = Manifest::from_toml_str(&source, directory.path()).expect("manifest");
        (directory, manifest)
    }

    fn empty_plan() -> Plan {
        Plan {
            base: None,
            head: Revision::new("head").expect("revision"),
            apps: Vec::new(),
        }
    }

    #[tokio::test]
    async fn preflight_runs_before_prepull() {
        let (_directory, manifest) = fixture(true, true, true);
        let operations = FakeOperations::default();
        let runner: Arc<dyn CommandRunner> = Arc::new(FakeCommandRunner::new());
        run_phase(&manifest, &empty_plan(), runner, true, true, &operations)
            .await
            .expect("phase succeeded");
        assert_eq!(
            *operations.events.lock().expect("state"),
            vec![
                "check:kindest/node:v1".to_owned(),
                "prepull:kindest/node:v1:registry.example.com/docker.io/kindest/node:v1".to_owned(),
            ]
        );
    }

    #[tokio::test]
    async fn preflight_failure_stops_before_prepull() {
        let (_directory, manifest) = fixture(true, true, true);
        let operations = FakeOperations {
            fail_check: Some("kindest/node:v1".to_owned()),
            ..FakeOperations::default()
        };
        let runner: Arc<dyn CommandRunner> = Arc::new(FakeCommandRunner::new());
        let error = run_phase(&manifest, &empty_plan(), runner, true, true, &operations)
            .await
            .expect_err("preflight failed");
        assert!(matches!(error, RunError::ImagePreflight { count: 1, .. }));
        assert_eq!(
            *operations.events.lock().expect("state"),
            vec!["check:kindest/node:v1".to_owned()]
        );
    }

    #[tokio::test]
    async fn prepull_failure_returns_aggregated_error() {
        let (_directory, manifest) = fixture(true, true, true);
        let operations = FakeOperations {
            fail_prepull: Some("kindest/node:v1".to_owned()),
            ..FakeOperations::default()
        };
        let runner: Arc<dyn CommandRunner> = Arc::new(FakeCommandRunner::new());
        let error = run_phase(&manifest, &empty_plan(), runner, true, true, &operations)
            .await
            .expect_err("prepull failed");
        let RunError::ImagePrepull { count, failures } = error else {
            panic!("unexpected error: {error:?}");
        };
        assert_eq!(count, 1);
        assert!(failures.contains("kindest/node:v1"), "{failures}");
        assert!(
            failures.contains("https://registry.example.com/v2/docker.io"),
            "{failures}"
        );
    }

    #[tokio::test]
    async fn prepull_requires_complete_explicit_node_images() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = r#"
[project]
name = "test"
root = "."

[cluster]
preflight_images = false
prepull_host_images = true

[telemetry]
enabled = false

[registry]
enabled = true
mirrors = [{ upstream = "docker.io", endpoint = "https://registry.example.com/v2/docker.io", override_path = true, fallback = false }]
"#;
        let manifest = Manifest::from_toml_str(source, directory.path()).expect("manifest");
        let operations = FakeOperations::default();
        let runner: Arc<dyn CommandRunner> = Arc::new(FakeCommandRunner::new());
        let error = run_phase(
            &manifest,
            &empty_plan(),
            Arc::clone(&runner),
            false,
            true,
            &operations,
        )
        .await
        .expect_err("prepull requires explicit node images");
        assert!(matches!(error, RunError::Config(_)));
        assert!(
            error
                .to_string()
                .contains("complete explicit kind node images")
        );
        assert!(operations.events.lock().expect("state").is_empty());

        std::fs::write(
            directory.path().join("kind.yaml"),
            "kind: Cluster\napiVersion: kind.x-k8s.io/v1alpha4\nnodes:\n  - role: control-plane\n    image: kindest/node:v1\n  - role: worker\n",
        )
        .expect("kind config");
        let source = source.replace(
            "prepull_host_images = true\n",
            "prepull_host_images = true\nkind_config = \"kind.yaml\"\n",
        );
        let manifest = Manifest::from_toml_str(&source, directory.path()).expect("manifest");
        let error = run_phase(
            &manifest,
            &empty_plan(),
            Arc::clone(&runner),
            false,
            true,
            &operations,
        )
        .await
        .expect_err("partial node images are incomplete");
        assert!(matches!(error, RunError::Config(_)));
        assert!(
            error
                .to_string()
                .contains("complete explicit kind node images")
        );
        assert!(operations.events.lock().expect("state").is_empty());
    }

    #[tokio::test]
    async fn preflight_without_explicit_node_images_still_checks_app_images() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(directory.path().join("demo")).expect("app dir");
        let source = r#"
[project]
name = "test"
root = "."

[cluster]
preflight_images = true
prepull_host_images = false

[telemetry]
enabled = false

[registry]
enabled = true
mirrors = [{ upstream = "docker.io", endpoint = "https://registry.example.com/v2/docker.io", override_path = true, fallback = false }]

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
"#;
        let manifest = Manifest::from_toml_str(source, directory.path()).expect("manifest");
        let plan = Plan {
            base: None,
            head: Revision::new("head").expect("revision"),
            apps: vec![astrarium_suite::plan::PlannedApp {
                name: astrarium_suite::AppName::new("demo").expect("app name"),
                reason: astrarium_suite::plan::SelectionReason::Explicit,
                wave: 0,
                requires: Vec::new(),
            }],
        };
        let runner = Arc::new(FakeCommandRunner::new());
        runner.push_output_for(
            "build",
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: demo\nspec:\n  template:\n    spec:\n      containers:\n        - name: app\n          image: docker.io/library/busybox:1\n",
        );
        let command_runner: Arc<dyn CommandRunner> = runner;
        let operations = FakeOperations::default();
        run_phase(&manifest, &plan, command_runner, true, false, &operations)
            .await
            .expect("app image preflight succeeds with a warning");
        assert_eq!(
            *operations.events.lock().expect("state"),
            vec!["check:docker.io/library/busybox:1".to_owned()]
        );
    }

    #[tokio::test]
    async fn registry_disabled_skips_all_image_operations() {
        let (_directory, manifest) = fixture(false, true, true);
        let operations = FakeOperations::default();
        let runner: Arc<dyn CommandRunner> = Arc::new(FakeCommandRunner::new());
        run_phase(&manifest, &empty_plan(), runner, true, true, &operations)
            .await
            .expect("skipped");
        assert!(operations.events.lock().expect("state").is_empty());
    }

    #[tokio::test]
    async fn prepull_only_does_not_render_selected_apps() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            directory.path().join("kind.yaml"),
            "kind: Cluster\napiVersion: kind.x-k8s.io/v1alpha4\nnodes:\n  - role: control-plane\n    image: kindest/node:v1\n",
        )
        .expect("kind config");
        let source = r#"
[project]
name = "test"
root = "."

[cluster]
kind_config = "kind.yaml"
preflight_images = false
prepull_host_images = true

[telemetry]
enabled = false

[registry]
enabled = true
mirrors = [{ upstream = "docker.io", endpoint = "https://registry.example.com/v2/docker.io", override_path = true, fallback = false }]

[[projects]]
name = "demo"
destinations = [{ namespace = "demo" }]

[[namespaces]]
name = "demo"

[[apps]]
name = "demo"
namespace = "demo"
project = "demo"
source = "missing"
renderer = "kustomize"
"#;
        let manifest = Manifest::from_toml_str(source, directory.path()).expect("manifest");
        let plan = Plan {
            base: None,
            head: Revision::new("head").expect("revision"),
            apps: vec![astrarium_suite::plan::PlannedApp {
                name: astrarium_suite::AppName::new("demo").expect("app name"),
                reason: astrarium_suite::plan::SelectionReason::Explicit,
                wave: 0,
                requires: Vec::new(),
            }],
        };
        let operations = FakeOperations::default();
        let runner = Arc::new(FakeCommandRunner::new());
        let command_runner: Arc<dyn CommandRunner> = runner.clone();
        run_phase(&manifest, &plan, command_runner, false, true, &operations)
            .await
            .expect("prepull succeeded without rendering");
        assert!(runner.calls().is_empty());
        assert_eq!(
            *operations.events.lock().expect("state"),
            vec![
                "prepull:kindest/node:v1:registry.example.com/docker.io/kindest/node:v1".to_owned()
            ]
        );
    }
}
