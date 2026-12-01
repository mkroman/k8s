//! Cluster lifecycle.
//!
//! Astrarium runs every test suite in a disposable [kind](https://kind.sigs.k8s.io/)
//! cluster. This module owns creation, reuse, kubeconfig handling and deletion.
//! It deliberately never shells out to `docker`: the generated kind
//! configuration and containerd `hosts.toml` files are the only integration
//! points with the container runtime.

mod kind_config;
mod registry;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bollard::Docker;
use bollard::container::LogOutput;
use bollard::exec::{CreateExecOptions, StartExecOptions, StartExecResults};
use bollard::query_parameters::ListContainersOptions;
use futures::StreamExt as _;
use thiserror::Error;
use tracing::{info, warn};

use astrarium_suite::manifest::RegistryMirror;
use astrarium_suite::{BoxFuture, ClusterName};
use astrarium_toolchain::command::{CommandOutput, CommandRunner, CommandSpec, Tool};

pub use registry::resolve_registry_host;

/// How long kind may take to create a cluster.
const CREATE_WAIT: Duration = Duration::from_secs(180);
/// The timeout for the `kind create cluster` process itself.
const CREATE_TIMEOUT: Duration = Duration::from_secs(300);
/// The timeout for `kind delete cluster`.
const DELETE_TIMEOUT: Duration = Duration::from_secs(300);
/// The timeout for `kind get clusters` and `kind export kubeconfig`.
const QUERY_TIMEOUT: Duration = Duration::from_secs(60);

/// Options for creating a test cluster.
#[derive(Clone, Debug)]
pub struct ClusterOptions {
    /// The cluster name.
    ///
    /// Astrarium only deletes clusters named `astrarium` or prefixed with
    /// `astrarium-`.
    pub name: ClusterName,
    /// The kind configuration file.
    ///
    /// The file is used as a base: nodes, kubeadm patches and other settings are
    /// preserved, and Astrarium adds the containerd settings and registry
    /// mounts it needs.
    pub kind_config: Option<PathBuf>,
    /// Where to write the kubeconfig.
    pub kubeconfig: PathBuf,
    /// A kind node image override.
    pub node_image: Option<String>,
    /// Reuse an existing cluster instead of creating one.
    pub reuse: bool,
    /// Mount containerd registry mirrors into the kind nodes.
    pub registry_enabled: bool,
    /// The host address reachable from kind nodes, or `auto`.
    ///
    /// `None` is treated as `auto`. The resolution order is
    /// [`resolve_registry_host`].
    pub registry_host: Option<String>,
    /// Registry mirrors to mount as containerd `hosts.toml` files.
    pub mirrors: Vec<RegistryMirror>,
    /// A working directory owned by the run.
    ///
    /// Generated kind configuration and `hosts.toml` files are written here.
    /// The directory must outlive the cluster: kind bind-mounts the
    /// `hosts.toml` files into the nodes and containerd reads them when it
    /// pulls an image.
    pub work_dir: PathBuf,
}

/// A created or reused cluster.
#[derive(Clone, Debug)]
pub struct ClusterHandle {
    /// The cluster name.
    pub name: ClusterName,
    /// The kubeconfig path.
    pub kubeconfig: PathBuf,
    /// Whether Astrarium created the cluster in this run.
    pub created: bool,
    /// The working directory that contains the generated kind configuration
    /// and registry mirror files.
    pub work_dir: PathBuf,
}

/// An error from cluster lifecycle management.
#[derive(Debug, Error)]
pub enum ClusterError {
    /// A required executable is missing.
    #[error("required executable {program:?} is not available")]
    MissingTool {
        /// The executable name.
        program: String,
    },
    /// An external command failed.
    #[error(transparent)]
    Command(#[from] astrarium_toolchain::command::CommandError),
    /// The kubeconfig could not be written.
    #[error("failed to write kubeconfig {path}: {source}")]
    Kubeconfig {
        /// The kubeconfig path.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// A filesystem operation failed.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The registry mirror configuration could not be prepared.
    #[error("failed to prepare registry mirror configuration: {0}")]
    Registry(String),
    /// The kind configuration could not be read or generated.
    #[error("invalid kind configuration: {0}")]
    KindConfig(String),
    /// The cluster name is not a valid kind cluster name.
    #[error("invalid cluster name {name:?}: {reason}")]
    InvalidName {
        /// The rejected name.
        name: String,
        /// The validation rule that failed.
        reason: &'static str,
    },
    /// The Docker daemon could not be reached or a node exec failed.
    #[error("Docker API error: {0}")]
    Docker(String),
    /// A node does not have the containerd configuration Astrarium requires.
    #[error("containerd configuration check failed for {node}: {message}")]
    Containerd {
        /// The kind node container.
        node: String,
        /// The failed setting.
        message: String,
    },
    /// The cluster is in an unexpected state.
    #[error("{0}")]
    State(String),
    /// Astrarium refused to delete a cluster it does not own.
    #[error(
        "refusing to delete cluster {0:?}: Astrarium only deletes clusters named \"astrarium\" or prefixed with \"astrarium-\""
    )]
    NotOwned(String),
}

impl ClusterError {
    fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}

/// Creates, reuses and deletes test clusters.
pub trait ClusterProvider: Send + Sync {
    /// Creates or reuses a cluster.
    fn create(&self, options: ClusterOptions)
    -> BoxFuture<'_, Result<ClusterHandle, ClusterError>>;

    /// Deletes a cluster.
    fn delete(&self, name: &ClusterName) -> BoxFuture<'_, Result<(), ClusterError>>;

    /// Lists clusters.
    fn list(&self) -> BoxFuture<'_, Result<Vec<ClusterName>, ClusterError>>;
}

/// Returns true when the cluster name is safe for Astrarium to delete.
#[must_use]
pub fn is_owned_cluster_name(name: &ClusterName) -> bool {
    name.as_str() == "astrarium" || name.as_str().starts_with("astrarium-")
}

/// Creates and deletes kind clusters with a [`CommandRunner`].
///
/// The runner is generic so tests can drive the generated configuration and
/// command lines without Docker or a live cluster.
#[derive(Clone, Debug)]
pub struct KindCluster<R> {
    runner: R,
}

impl<R> KindCluster<R> {
    /// Creates a provider that invokes kind through `runner`.
    pub const fn new(runner: R) -> Self {
        Self { runner }
    }

    /// Returns the command runner.
    pub const fn runner(&self) -> &R {
        &self.runner
    }
}

impl<R: CommandRunner> KindCluster<R> {
    /// Creates or reuses a kind cluster.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError`] when the kind configuration is invalid, kind
    /// fails, the cluster already exists without `reuse`, or the kubeconfig
    /// cannot be written.
    #[tracing::instrument(
        name = "create cluster",
        skip_all,
        fields(
            astrarium.cluster.name = %options.name,
            astrarium.phase = "cluster.create",
        )
    )]
    pub async fn create_cluster(
        &self,
        options: ClusterOptions,
    ) -> Result<ClusterHandle, ClusterError> {
        let clusters = self.list_clusters().await?;
        let exists = clusters.contains(&options.name);
        if exists && !options.reuse {
            return Err(ClusterError::State(format!(
                "kind cluster {:?} already exists; delete it with `astrarium cluster delete {}` or set reuse",
                options.name.as_str(),
                options.name
            )));
        }

        fs::create_dir_all(&options.work_dir)
            .map_err(|source| ClusterError::io(&options.work_dir, source))?;
        let work_dir = fs::canonicalize(&options.work_dir)
            .map_err(|source| ClusterError::io(&options.work_dir, source))?;

        if let Some(parent) = options.kubeconfig.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| ClusterError::io(parent, source))?;
        }

        if exists {
            if options.registry_enabled && !options.mirrors.is_empty() {
                warn!(
                    cluster = %options.name,
                    "reusing a cluster does not apply registry mirror mounts; recreate the cluster to pick them up"
                );
            }
            self.export_kubeconfig(&options.name, &options.kubeconfig)
                .await?;
            return Ok(ClusterHandle {
                name: options.name,
                kubeconfig: options.kubeconfig,
                created: false,
                work_dir,
            });
        }

        let registry_host = if options.registry_enabled && !options.mirrors.is_empty() {
            Some(resolve_registry_host(
                options.registry_host.as_deref().unwrap_or("auto"),
            )?)
        } else {
            None
        };
        let mounts = if let Some(host) = &registry_host {
            registry::prepare(&work_dir, host, &options.mirrors)?
        } else {
            Vec::new()
        };

        let base = options
            .kind_config
            .as_ref()
            .map(|path| fs::read_to_string(path).map_err(|source| ClusterError::io(path, source)))
            .transpose()?;
        let config = kind_config::generate(base.as_deref(), &mounts)?;
        let config_path = work_dir.join("kind-config.yaml");
        fs::write(&config_path, config).map_err(|source| ClusterError::io(&config_path, source))?;

        let mut arguments = vec![
            "create".to_owned(),
            "cluster".to_owned(),
            "--name".to_owned(),
            options.name.as_str().to_owned(),
            "--config".to_owned(),
            config_path.display().to_string(),
            "--kubeconfig".to_owned(),
            options.kubeconfig.display().to_string(),
            "--wait".to_owned(),
            format!("{}s", CREATE_WAIT.as_secs()),
        ];
        if let Some(image) = &options.node_image {
            arguments.push("--image".to_owned());
            arguments.push(image.clone());
        }

        self.run_kind(arguments, CREATE_TIMEOUT).await?;
        Ok(ClusterHandle {
            name: options.name,
            kubeconfig: options.kubeconfig,
            created: true,
            work_dir,
        })
    }

    /// Deletes a kind cluster.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError::NotOwned`] when the name is not an Astrarium
    /// cluster, and [`ClusterError`] when kind fails.
    #[tracing::instrument(
        name = "delete cluster",
        skip_all,
        fields(
            astrarium.cluster.name = %name,
            astrarium.phase = "cluster.delete",
        )
    )]
    pub async fn delete_cluster(&self, name: &ClusterName) -> Result<(), ClusterError> {
        if !is_owned_cluster_name(name) {
            return Err(ClusterError::NotOwned(name.as_str().to_owned()));
        }
        self.run_kind(
            vec![
                "delete".to_owned(),
                "cluster".to_owned(),
                "--name".to_owned(),
                name.as_str().to_owned(),
            ],
            DELETE_TIMEOUT,
        )
        .await?;
        Ok(())
    }

    /// Lists kind clusters.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError::InvalidName`] when kind reports a cluster name
    /// that is not a DNS-1123 label, and [`ClusterError`] when kind fails.
    pub async fn list_clusters(&self) -> Result<Vec<ClusterName>, ClusterError> {
        let output = self
            .run_kind(vec!["get".to_owned(), "clusters".to_owned()], QUERY_TIMEOUT)
            .await?;
        let mut clusters = output
            .stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ClusterName::new)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| ClusterError::InvalidName {
                name: error.value,
                reason: error.reason,
            })?;
        clusters.sort();
        Ok(clusters)
    }

    /// Removes an image from every node in the cluster.
    ///
    /// This is used by cold-image probes such as Spegel. Docker is accessed
    /// through its API (the Rust binary never invokes the `docker` CLI); the
    /// node's `crictl` is tried first, with `ctr` as a fallback.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError::Docker`] when the daemon or an exec fails, and
    /// [`ClusterError::State`] when an image cannot be removed.
    pub async fn remove_image_from_nodes(
        &self,
        cluster: &ClusterName,
        image: &str,
    ) -> Result<(), ClusterError> {
        let docker = docker_client()?;
        let containers = node_containers(&docker, cluster).await?;
        if containers.is_empty() {
            return Err(ClusterError::State(format!(
                "kind cluster {:?} has no node containers",
                cluster.as_str()
            )));
        }
        for container in containers {
            let script = r#"
image="$1"
if out=$(crictl rmi "$image" 2>&1); then exit 0; fi
case "$out" in
  *"no such image"*|*"not found"*|*"does not exist"*) exit 0 ;;
esac
if out=$(ctr -n k8s.io images rm --sync "$image" 2>&1); then exit 0; fi
case "$out" in
  *"no such image"*|*"not found"*|*"does not exist"*) exit 0 ;;
esac
printf '%s
' "$out" >&2
exit 1
"#;
            let (code, stdout, stderr) = docker_exec(
                &docker,
                &container,
                vec![
                    "sh".to_owned(),
                    "-c".to_owned(),
                    script.to_owned(),
                    "sh".to_owned(),
                    image.to_owned(),
                ],
            )
            .await?;
            if code != 0 {
                return Err(ClusterError::State(format!(
                    "could not remove image {image} from kind node {container}: {}",
                    if stderr.trim().is_empty() {
                        stdout.trim()
                    } else {
                        stderr.trim()
                    }
                )));
            }
            info!(node = %container, image, "cold-start image is absent");
        }
        Ok(())
    }

    /// Verifies the containerd settings the registry mirrors and Spegel rely on.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError::Containerd`] when a required setting is absent.
    pub async fn verify_containerd_config(
        &self,
        cluster: &ClusterName,
    ) -> Result<(), ClusterError> {
        let docker = docker_client()?;
        let containers = node_containers(&docker, cluster).await?;
        for container in containers {
            let (code, stdout, stderr) = docker_exec(
                &docker,
                &container,
                vec![
                    "sh".to_owned(),
                    "-c".to_owned(),
                    "cat /etc/containerd/config.toml".to_owned(),
                ],
            )
            .await?;
            if code != 0 {
                return Err(ClusterError::Containerd {
                    node: container,
                    message: format!("could not read config: {}", stderr.trim()),
                });
            }
            for (needle, message) in [
                (
                    "config_path = \"/etc/containerd/certs.d\"",
                    "config_path is not /etc/containerd/certs.d",
                ),
                (
                    "discard_unpacked_layers = false",
                    "discard_unpacked_layers is not false",
                ),
                (
                    "content_sharing_policy = \"isolated\"",
                    "content_sharing_policy is not isolated",
                ),
            ] {
                if !stdout.lines().any(|line| line.trim() == needle) {
                    return Err(ClusterError::Containerd {
                        node: container,
                        message: message.to_owned(),
                    });
                }
            }
            info!(node = %container, "containerd configuration verified");
        }
        Ok(())
    }

    /// Deletes a cluster that this run created, unless `keep` is set.
    ///
    /// A reused cluster is never deleted: it belongs to the caller.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError`] when kind fails to delete the cluster.
    pub async fn cleanup(&self, handle: &ClusterHandle, keep: bool) -> Result<(), ClusterError> {
        if keep || !handle.created {
            return Ok(());
        }
        self.delete_cluster(&handle.name).await
    }

    async fn export_kubeconfig(
        &self,
        name: &ClusterName,
        kubeconfig: &Path,
    ) -> Result<(), ClusterError> {
        self.run_kind(
            vec![
                "export".to_owned(),
                "kubeconfig".to_owned(),
                "--name".to_owned(),
                name.as_str().to_owned(),
                "--kubeconfig".to_owned(),
                kubeconfig.display().to_string(),
            ],
            QUERY_TIMEOUT,
        )
        .await?;
        Ok(())
    }

    async fn run_kind(
        &self,
        arguments: Vec<String>,
        timeout: Duration,
    ) -> Result<CommandOutput, ClusterError> {
        let spec = CommandSpec::new(Tool::Kind)
            .args(arguments)
            .timeout(timeout);
        self.runner.run(spec).await.map_err(ClusterError::from)
    }
}

impl<R: CommandRunner> ClusterProvider for KindCluster<R> {
    fn create(
        &self,
        options: ClusterOptions,
    ) -> BoxFuture<'_, Result<ClusterHandle, ClusterError>> {
        Box::pin(self.create_cluster(options))
    }

    fn delete(&self, name: &ClusterName) -> BoxFuture<'_, Result<(), ClusterError>> {
        let name = name.clone();
        Box::pin(async move { self.delete_cluster(&name).await })
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<ClusterName>, ClusterError>> {
        Box::pin(self.list_clusters())
    }
}

fn docker_client() -> Result<Docker, ClusterError> {
    Docker::connect_with_local_defaults().map_err(|error| ClusterError::Docker(error.to_string()))
}

async fn node_containers(
    docker: &Docker,
    cluster: &ClusterName,
) -> Result<Vec<String>, ClusterError> {
    let mut filters = HashMap::new();
    filters.insert(
        "label".to_owned(),
        vec![format!("io.x-k8s.kind.cluster={cluster}")],
    );
    let options = ListContainersOptions {
        all: true,
        filters: Some(filters),
        ..ListContainersOptions::default()
    };
    let containers = docker
        .list_containers(Some(options))
        .await
        .map_err(|error| ClusterError::Docker(error.to_string()))?;
    Ok(containers
        .into_iter()
        .filter_map(|container| container.id)
        .collect())
}

async fn docker_exec(
    docker: &Docker,
    container: &str,
    command: Vec<String>,
) -> Result<(i64, String, String), ClusterError> {
    let exec = docker
        .create_exec(
            container,
            CreateExecOptions {
                cmd: Some(command),
                attach_stdout: Some(true),
                attach_stderr: Some(true),
                ..CreateExecOptions::default()
            },
        )
        .await
        .map_err(|error| ClusterError::Docker(error.to_string()))?;
    let results = docker
        .start_exec(&exec.id, None::<StartExecOptions>)
        .await
        .map_err(|error| ClusterError::Docker(error.to_string()))?;
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let StartExecResults::Attached { mut output, .. } = results {
        while let Some(item) = output.next().await {
            let item = item.map_err(|error| ClusterError::Docker(error.to_string()))?;
            match item {
                LogOutput::StdOut { message } | LogOutput::Console { message } => {
                    stdout.push_str(&String::from_utf8_lossy(&message));
                }
                LogOutput::StdErr { message } => {
                    stderr.push_str(&String::from_utf8_lossy(&message));
                }
                LogOutput::StdIn { .. } => {}
            }
        }
    } else {
        return Err(ClusterError::Docker(
            "Docker returned a detached exec".to_owned(),
        ));
    }
    let inspect = docker
        .inspect_exec(&exec.id)
        .await
        .map_err(|error| ClusterError::Docker(error.to_string()))?;
    Ok((inspect.exit_code.unwrap_or(-1), stdout, stderr))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::os::unix::process::ExitStatusExt as _;
    use std::sync::{Arc, Mutex};

    use astrarium_toolchain::command::{CommandError, CommandSpec};

    use super::*;

    #[derive(Clone, Default)]
    struct FakeRunner {
        calls: Arc<Mutex<Vec<CommandSpec>>>,
        responses: Arc<Mutex<VecDeque<CommandOutput>>>,
    }

    impl FakeRunner {
        fn with_stdout(outputs: impl IntoIterator<Item = &'static str>) -> Self {
            let runner = Self::default();
            for stdout in outputs {
                runner
                    .responses
                    .lock()
                    .expect("responses lock")
                    .push_back(success(stdout));
            }
            runner
        }

        fn calls(&self) -> Vec<CommandSpec> {
            self.calls.lock().expect("calls lock").clone()
        }
    }

    fn success(stdout: &str) -> CommandOutput {
        CommandOutput {
            status: std::process::ExitStatus::from_raw(0),
            stdout: stdout.to_owned(),
            stderr: String::new(),
            command: "kind".to_owned(),
        }
    }

    fn name(value: &str) -> ClusterName {
        ClusterName::new(value).expect("valid cluster name")
    }

    impl CommandRunner for FakeRunner {
        fn run(
            &self,
            spec: CommandSpec,
        ) -> astrarium_suite::BoxFuture<'_, Result<CommandOutput, CommandError>> {
            Box::pin(async move {
                self.calls.lock().expect("calls lock").push(spec.clone());
                let response = self
                    .responses
                    .lock()
                    .expect("responses lock")
                    .pop_front()
                    .unwrap_or_else(|| success(""));
                Ok(response)
            })
        }
    }

    fn options(work_dir: &Path) -> ClusterOptions {
        ClusterOptions {
            name: name("astrarium-test"),
            kind_config: None,
            kubeconfig: work_dir.join("kubeconfig"),
            node_image: None,
            reuse: false,
            registry_enabled: true,
            registry_host: Some("192.0.2.10".to_owned()),
            mirrors: vec![
                RegistryMirror {
                    upstream: "docker.io".to_owned(),
                    endpoint: "http://{host}:5000".to_owned(),
                    override_path: false,
                    fallback: true,
                },
                RegistryMirror {
                    upstream: "ghcr.io".to_owned(),
                    endpoint: "http://{host}:5002".to_owned(),
                    override_path: false,
                    fallback: true,
                },
            ],
            work_dir: work_dir.join("work"),
        }
    }

    #[test]
    fn only_astrarium_clusters_are_owned() {
        assert!(is_owned_cluster_name(&name("astrarium")));
        assert!(is_owned_cluster_name(&name("astrarium-mosquitto")));
        assert!(!is_owned_cluster_name(&name("e2e-mosquitto")));
        assert!(!is_owned_cluster_name(&name("kind")));
        assert!(!is_owned_cluster_name(&name("astrariumx")));
    }

    #[test]
    fn cluster_names_are_validated() {
        assert!(ClusterName::new("astrarium").is_ok());
        assert!(ClusterName::new("astrarium-mosquitto").is_ok());
        assert!(ClusterName::new("").is_err());
        assert!(ClusterName::new("Astrarium").is_err());
        assert!(ClusterName::new("-astrarium").is_err());
        assert!(ClusterName::new("astrarium_").is_err());
    }

    #[tokio::test]
    async fn create_generates_config_and_registry_mounts() {
        let directory = tempfile::tempdir().expect("tempdir");
        let runner = FakeRunner::with_stdout([""]);
        let cluster = KindCluster::new(runner.clone());

        let handle = cluster
            .create_cluster(options(directory.path()))
            .await
            .expect("cluster created");
        assert!(handle.created);
        assert_eq!(handle.name.as_str(), "astrarium-test");

        let calls = runner.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].args, ["get", "clusters"]);
        assert_eq!(calls[1].args[0..2], ["create", "cluster"]);
        assert!(calls[1].args.iter().any(|arg| arg == "astrarium-test"));
        assert!(calls[1].args.iter().any(|arg| arg == "--kubeconfig"));

        let config_path = handle.work_dir.join("kind-config.yaml");
        let config = fs::read_to_string(&config_path).expect("kind config");
        assert!(config.contains("config_path = \"/etc/containerd/certs.d\""));
        assert!(config.contains("discard_unpacked_layers = false"));
        assert!(config.contains("content_sharing_policy = \"isolated\""));
        assert!(config.contains("/etc/containerd/certs.d/docker.io/hosts.toml"));
        assert!(config.contains("/etc/containerd/certs.d/registry-1.docker.io/hosts.toml"));
        assert!(config.contains("/etc/containerd/certs.d/ghcr.io/hosts.toml"));

        let docker_hosts =
            fs::read_to_string(handle.work_dir.join("registry/docker.io/hosts.toml"))
                .expect("docker hosts.toml");
        assert!(docker_hosts.contains("server = \"https://registry-1.docker.io\""));
        assert!(docker_hosts.contains("http://192.0.2.10:5000"));
        assert!(docker_hosts.contains("capabilities = [\"pull\", \"resolve\"]"));

        let ghcr_hosts = fs::read_to_string(handle.work_dir.join("registry/ghcr.io/hosts.toml"))
            .expect("ghcr hosts.toml");
        assert!(ghcr_hosts.contains("server = \"https://ghcr.io\""));
        assert!(ghcr_hosts.contains("http://192.0.2.10:5002"));
    }

    #[tokio::test]
    async fn reuse_does_not_create_and_exports_kubeconfig() {
        let directory = tempfile::tempdir().expect("tempdir");
        let runner = FakeRunner::with_stdout(["astrarium-test\n", ""]);
        let cluster = KindCluster::new(runner.clone());
        let mut options = options(directory.path());
        options.reuse = true;
        options.registry_enabled = false;
        options.mirrors.clear();

        let handle = cluster.create_cluster(options).await.expect("reused");
        assert!(!handle.created);
        let calls = runner.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].args, ["get", "clusters"]);
        assert_eq!(calls[1].args[0..2], ["export", "kubeconfig"]);
    }

    #[tokio::test]
    async fn existing_cluster_without_reuse_is_an_error() {
        let directory = tempfile::tempdir().expect("tempdir");
        let runner = FakeRunner::with_stdout(["astrarium-test\n"]);
        let cluster = KindCluster::new(runner.clone());
        let error = cluster
            .create_cluster(options(directory.path()))
            .await
            .expect_err("existing cluster rejected");
        assert!(matches!(error, ClusterError::State(_)));
        assert_eq!(runner.calls().len(), 1);
    }

    #[tokio::test]
    async fn delete_refuses_unowned_clusters_without_running_kind() {
        let runner = FakeRunner::default();
        let cluster = KindCluster::new(runner.clone());
        let error = cluster
            .delete_cluster(&name("e2e-mosquitto"))
            .await
            .expect_err("unowned cluster rejected");
        assert!(matches!(error, ClusterError::NotOwned(_)));
        assert!(runner.calls().is_empty());
    }

    #[tokio::test]
    async fn delete_runs_kind_for_owned_clusters() {
        let runner = FakeRunner::with_stdout([""]);
        let cluster = KindCluster::new(runner.clone());
        cluster
            .delete_cluster(&name("astrarium-mosquitto"))
            .await
            .expect("deleted");
        assert_eq!(
            runner.calls()[0].args,
            ["delete", "cluster", "--name", "astrarium-mosquitto"]
        );
    }

    #[tokio::test]
    async fn cleanup_respects_keep_and_reuse() {
        let runner = FakeRunner::with_stdout([""]);
        let cluster = KindCluster::new(runner.clone());
        let created = ClusterHandle {
            name: name("astrarium-test"),
            kubeconfig: PathBuf::from("/tmp/kubeconfig"),
            created: true,
            work_dir: PathBuf::from("/tmp/work"),
        };
        cluster.cleanup(&created, true).await.expect("kept");
        assert!(runner.calls().is_empty());

        cluster.cleanup(&created, false).await.expect("deleted");
        assert_eq!(runner.calls().len(), 1);

        let reused = ClusterHandle {
            created: false,
            ..created
        };
        cluster.cleanup(&reused, false).await.expect("reused kept");
        assert_eq!(runner.calls().len(), 1);
    }

    #[tokio::test]
    async fn list_clusters_is_sorted() {
        let runner = FakeRunner::with_stdout(["zeta\nalpha\n\n"]);
        let cluster = KindCluster::new(runner);
        assert_eq!(
            cluster.list_clusters().await.expect("list"),
            [name("alpha"), name("zeta")]
        );
    }

    #[tokio::test]
    async fn list_clusters_rejects_invalid_kind_output() {
        let runner = FakeRunner::with_stdout(["astrarium\nNot_A_Cluster\n"]);
        let cluster = KindCluster::new(runner);
        let error = cluster
            .list_clusters()
            .await
            .expect_err("invalid kind output rejected");
        match error {
            ClusterError::InvalidName { name, reason } => {
                assert_eq!(name, "Not_A_Cluster");
                assert_eq!(
                    reason,
                    "must contain only lowercase ASCII letters, digits and '-'"
                );
            }
            other => panic!("expected InvalidName, got {other:?}"),
        }
    }
}
