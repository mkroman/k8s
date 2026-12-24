//! Docker access for kind node maintenance.

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use bollard::Docker;
use bollard::auth::DockerCredentials;
use bollard::container::LogOutput;
use bollard::exec::{CreateExecOptions, StartExecOptions, StartExecResults};
use bollard::query_parameters::{
    CreateImageOptionsBuilder, InspectImageOptions, ListContainersOptions, TagImageOptionsBuilder,
};
use tracing::info;

use astrarium_suite::ClusterName;

use super::containerd;
use super::error::ClusterError;
use super::registry::RegistryAuth;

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
pub async fn verify_containerd_config(cluster: &ClusterName) -> Result<(), ClusterError> {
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
        if let Some(message) = containerd::missing_setting(&stdout) {
            return Err(ClusterError::Containerd {
                node: container,
                message: message.to_owned(),
            });
        }
        info!(node = %container, "containerd configuration verified");
    }
    Ok(())
}

/// Backend operations for pre-pulling host images through a mirror.
///
/// The trait is a small boundary so tests and orchestration can verify pull
/// retries, tagging and inspection without a Docker daemon.
#[async_trait]
pub trait HostImageBackend: Send + Sync + fmt::Debug {
    /// Pulls `image` from the mirror, authenticating with `auth` when present.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError::Docker`] or [`ClusterError::Image`] when the
    /// pull fails.
    async fn pull(&self, image: &str, auth: Option<&RegistryAuth>) -> Result<(), ClusterError>;

    /// Tags `image` as `repository:tag` in the local Docker image store.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError::Docker`] or [`ClusterError::Image`] when the
    /// tag operation fails.
    async fn tag(&self, image: &str, repository: &str, tag: &str) -> Result<(), ClusterError>;

    /// Verifies that `image` exists in the local Docker image store.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError::Docker`] or [`ClusterError::Image`] when the
    /// image cannot be inspected.
    async fn inspect(&self, image: &str) -> Result<(), ClusterError>;
}

/// Production [`HostImageBackend`] backed by the Docker API through `bollard`.
pub struct DockerHostImageBackend {
    docker: Docker,
}

impl fmt::Debug for DockerHostImageBackend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DockerHostImageBackend")
            .finish_non_exhaustive()
    }
}

impl DockerHostImageBackend {
    /// Connects to the local Docker daemon using its default socket.
    ///
    /// # Errors
    ///
    /// Returns [`ClusterError::Docker`] when the Docker client cannot be
    /// constructed.
    pub fn new() -> Result<Self, ClusterError> {
        Ok(Self {
            docker: docker_client()?,
        })
    }
}

#[async_trait]
impl HostImageBackend for DockerHostImageBackend {
    async fn pull(&self, image: &str, auth: Option<&RegistryAuth>) -> Result<(), ClusterError> {
        use futures::StreamExt as _;

        let options = CreateImageOptionsBuilder::default()
            .from_image(image)
            .build();
        let credentials = auth.map(|auth| DockerCredentials {
            username: Some(auth.username().to_owned()),
            password: Some(auth.password().to_owned()),
            serveraddress: registry_host_from_reference(image),
            ..DockerCredentials::default()
        });
        let mut stream = self.docker.create_image(Some(options), None, credentials);
        while let Some(item) = stream.next().await {
            item.map_err(|error| ClusterError::Image(error.to_string()))?;
        }
        Ok(())
    }

    async fn tag(&self, image: &str, repository: &str, tag: &str) -> Result<(), ClusterError> {
        let options = TagImageOptionsBuilder::default()
            .repo(repository)
            .tag(tag)
            .build();
        self.docker
            .tag_image(image, Some(options))
            .await
            .map_err(|error| ClusterError::Image(error.to_string()))
    }

    async fn inspect(&self, image: &str) -> Result<(), ClusterError> {
        self.docker
            .inspect_image(image, None::<InspectImageOptions>)
            .await
            .map(|_| ())
            .map_err(|error| ClusterError::Image(error.to_string()))
    }
}

/// Retry settings for [`prepull_host_image`].
#[derive(Clone, Copy, Debug)]
pub struct HostImagePullOptions {
    /// Maximum number of pull attempts; values below one are treated as one.
    pub attempts: usize,
    /// Delay before the first retry; doubles on every subsequent retry.
    pub initial_delay: Duration,
}

impl Default for HostImagePullOptions {
    fn default() -> Self {
        Self {
            attempts: 3,
            initial_delay: Duration::from_secs(1),
        }
    }
}

/// Pulls `mirror_ref` from its configured mirror and tags it as `original_ref`.
///
/// The function never falls back to the original upstream reference: every
/// pull attempt uses `mirror_ref`. Pull failures are retried with exponential
/// backoff up to [`HostImagePullOptions::attempts`]. When `mirror_ref` already
/// equals `original_ref` (an image that already references the mirror host),
/// no self-tag is needed. After tagging, the original reference is inspected
/// to verify it exists locally.
///
/// # Errors
///
/// Returns [`ClusterError::Image`] when `original_ref` is digest-only or
/// cannot be retagged, when every pull attempt fails, or when tagging or
/// inspecting the result fails.
pub async fn prepull_host_image(
    backend: &dyn HostImageBackend,
    mirror_ref: &str,
    original_ref: &str,
    auth: Option<&RegistryAuth>,
    options: HostImagePullOptions,
) -> Result<(), ClusterError> {
    let (repository, tag) = retag_target(original_ref)?;
    let attempts = options.attempts.max(1);
    let mut last_error = None;
    for attempt in 1..=attempts {
        match backend.pull(mirror_ref, auth).await {
            Ok(()) => {
                last_error = None;
                break;
            }
            Err(error) => {
                last_error = Some(error);
                if attempt < attempts {
                    let shift = u32::try_from(attempt - 1).unwrap_or(u32::MAX).min(31);
                    let delay = options.initial_delay.saturating_mul(1_u32 << shift);
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                }
            }
        }
    }
    if let Some(error) = last_error {
        return Err(ClusterError::Image(format!(
            "could not pull {mirror_ref} after {attempts} attempt(s): {error}"
        )));
    }

    if mirror_ref != original_ref {
        backend
            .tag(mirror_ref, &repository, &tag)
            .await
            .map_err(|error| {
                ClusterError::Image(format!(
                    "could not tag {mirror_ref} as {original_ref}: {error}"
                ))
            })?;
    }
    backend.inspect(original_ref).await.map_err(|error| {
        ClusterError::Image(format!(
            "could not inspect {original_ref} after pre-pulling {mirror_ref}: {error}"
        ))
    })?;
    Ok(())
}

fn registry_host_from_reference(reference: &str) -> Option<String> {
    let first = reference.split('/').next()?;
    if reference.contains('/')
        && (first.contains('.') || first.contains(':') || first == "localhost")
    {
        Some(first.to_owned())
    } else {
        None
    }
}

fn retag_target(original_ref: &str) -> Result<(String, String), ClusterError> {
    let trimmed = original_ref.trim();
    if trimmed.is_empty() {
        return Err(ClusterError::Image(
            "host image reference must not be empty".to_owned(),
        ));
    }
    let (without_digest, digest) = match trimmed.rsplit_once('@') {
        Some((left, digest)) => (left, Some(digest)),
        None => (trimmed, None),
    };
    if digest.is_some_and(str::is_empty) {
        return Err(ClusterError::Image(format!(
            "host image reference {original_ref:?} has an empty digest"
        )));
    }
    let last_slash = without_digest.rfind('/');
    let tag_separator = without_digest
        .rfind(':')
        .filter(|separator| last_slash.is_none_or(|slash| *separator > slash));
    let (repository, tag) = tag_separator.map_or((without_digest, None), |separator| {
        (
            &without_digest[..separator],
            Some(&without_digest[separator + 1..]),
        )
    });
    if repository.is_empty() {
        return Err(ClusterError::Image(format!(
            "host image reference {original_ref:?} has no repository"
        )));
    }
    if tag.is_some_and(str::is_empty) {
        return Err(ClusterError::Image(format!(
            "host image reference {original_ref:?} has an empty tag"
        )));
    }
    let tag = match (tag, digest) {
        (Some(tag), _) => tag.to_owned(),
        (None, Some(_)) => {
            return Err(ClusterError::Image(format!(
                "digest-only host image {original_ref:?} cannot be retagged by the Docker daemon; pin a tag"
            )));
        }
        (None, None) => "latest".to_owned(),
    };
    Ok((repository.to_owned(), tag))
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
    use futures::StreamExt as _;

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
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Call {
        Pull {
            image: String,
            authenticated: bool,
        },
        Tag {
            image: String,
            repository: String,
            tag: String,
        },
        Inspect {
            image: String,
        },
    }

    #[derive(Debug, Default)]
    struct RecordingBackend {
        state: Mutex<RecordingState>,
    }

    #[derive(Debug, Default)]
    struct RecordingState {
        calls: Vec<Call>,
        pull_errors: std::collections::VecDeque<String>,
        tag_error: Option<String>,
        inspect_error: Option<String>,
    }

    impl RecordingBackend {
        fn push_pull_error(&self, message: &str) {
            self.state
                .lock()
                .expect("state")
                .pull_errors
                .push_back(message.to_owned());
        }

        fn set_tag_error(&self, message: &str) {
            self.state.lock().expect("state").tag_error = Some(message.to_owned());
        }

        fn set_inspect_error(&self, message: &str) {
            self.state.lock().expect("state").inspect_error = Some(message.to_owned());
        }

        fn calls(&self) -> Vec<Call> {
            self.state.lock().expect("state").calls.clone()
        }
    }

    #[async_trait]
    impl HostImageBackend for RecordingBackend {
        async fn pull(&self, image: &str, auth: Option<&RegistryAuth>) -> Result<(), ClusterError> {
            let error = {
                let mut state = self.state.lock().expect("state");
                state.calls.push(Call::Pull {
                    image: image.to_owned(),
                    authenticated: auth.is_some(),
                });
                state.pull_errors.pop_front()
            };
            if let Some(message) = error {
                return Err(ClusterError::Image(message));
            }
            Ok(())
        }

        async fn tag(&self, image: &str, repository: &str, tag: &str) -> Result<(), ClusterError> {
            let error = {
                let mut state = self.state.lock().expect("state");
                state.calls.push(Call::Tag {
                    image: image.to_owned(),
                    repository: repository.to_owned(),
                    tag: tag.to_owned(),
                });
                state.tag_error.clone()
            };
            if let Some(message) = error {
                return Err(ClusterError::Image(message));
            }
            Ok(())
        }

        async fn inspect(&self, image: &str) -> Result<(), ClusterError> {
            let error = {
                let mut state = self.state.lock().expect("state");
                state.calls.push(Call::Inspect {
                    image: image.to_owned(),
                });
                state.inspect_error.clone()
            };
            if let Some(message) = error {
                return Err(ClusterError::Image(message));
            }
            Ok(())
        }
    }

    fn auth() -> RegistryAuth {
        RegistryAuth::new("user", "secret")
    }

    fn options() -> HostImagePullOptions {
        HostImagePullOptions {
            attempts: 3,
            initial_delay: Duration::ZERO,
        }
    }

    #[tokio::test]
    async fn pulls_through_the_mirror_tags_and_inspects_the_original() {
        let backend = RecordingBackend::default();
        let credentials = auth();
        prepull_host_image(
            &backend,
            "registry.example.com/docker.io/kindest/node:v1.37.0",
            "kindest/node:v1.37.0",
            Some(&credentials),
            options(),
        )
        .await
        .expect("pre-pulled");
        assert_eq!(
            backend.calls(),
            vec![
                Call::Pull {
                    image: "registry.example.com/docker.io/kindest/node:v1.37.0".to_owned(),
                    authenticated: true,
                },
                Call::Tag {
                    image: "registry.example.com/docker.io/kindest/node:v1.37.0".to_owned(),
                    repository: "kindest/node".to_owned(),
                    tag: "v1.37.0".to_owned(),
                },
                Call::Inspect {
                    image: "kindest/node:v1.37.0".to_owned(),
                },
            ]
        );
    }

    #[tokio::test]
    async fn retries_only_the_mirror_reference() {
        let backend = RecordingBackend::default();
        backend.push_pull_error("first");
        backend.push_pull_error("second");
        prepull_host_image(
            &backend,
            "registry.example.com/docker.io/kindest/node:v1.37.0",
            "kindest/node:v1.37.0",
            None,
            options(),
        )
        .await
        .expect("pre-pulled after retries");
        let calls = backend.calls();
        let pulls: Vec<_> = calls
            .iter()
            .filter(|call| matches!(call, Call::Pull { .. }))
            .collect();
        assert_eq!(pulls.len(), 3);
        for call in pulls {
            assert!(matches!(
                call,
                Call::Pull { image, .. }
                    if image == "registry.example.com/docker.io/kindest/node:v1.37.0"
            ));
        }
        assert!(matches!(
            calls.last(),
            Some(Call::Inspect { image }) if image == "kindest/node:v1.37.0"
        ));
    }

    #[tokio::test]
    async fn stops_after_the_bounded_attempts_without_tagging() {
        let backend = RecordingBackend::default();
        for _ in 0..3 {
            backend.push_pull_error("missing");
        }
        let error = prepull_host_image(
            &backend,
            "registry.example.com/docker.io/kindest/node:v1.37.0",
            "kindest/node:v1.37.0",
            None,
            options(),
        )
        .await
        .expect_err("pull failed");
        assert!(matches!(error, ClusterError::Image(_)));
        let calls = backend.calls();
        assert_eq!(calls.len(), 3);
        assert!(calls.iter().all(|call| matches!(call, Call::Pull { .. })));
    }

    #[tokio::test]
    async fn already_mirror_prefixed_image_is_not_retagged() {
        let backend = RecordingBackend::default();
        let reference = "registry.example.com/docker.io/kindest/node:v1.37.0";
        prepull_host_image(&backend, reference, reference, None, options())
            .await
            .expect("pre-pulled");
        assert_eq!(
            backend.calls(),
            vec![
                Call::Pull {
                    image: reference.to_owned(),
                    authenticated: false,
                },
                Call::Inspect {
                    image: reference.to_owned(),
                },
            ]
        );
    }

    #[tokio::test]
    async fn digest_only_and_invalid_references_fail_before_pulling() {
        let backend = RecordingBackend::default();
        let error = prepull_host_image(
            &backend,
            "registry.example.com/docker.io/kindest/node@sha256:abc",
            "kindest/node@sha256:abc",
            None,
            options(),
        )
        .await
        .expect_err("digest-only reference");
        assert!(error.to_string().contains("digest-only"), "{error}");
        assert_eq!(backend.calls().len(), 0);

        let error = prepull_host_image(&backend, "mirror/demo", "demo:", None, options())
            .await
            .expect_err("empty tag");
        assert!(error.to_string().contains("empty tag"), "{error}");
        assert_eq!(backend.calls().len(), 0);
    }

    #[tokio::test]
    async fn untagged_original_is_tagged_as_latest() {
        let backend = RecordingBackend::default();
        prepull_host_image(
            &backend,
            "registry.example.com/docker.io/library/busybox:1",
            "busybox",
            None,
            options(),
        )
        .await
        .expect("pre-pulled");
        assert!(backend.calls().contains(&Call::Tag {
            image: "registry.example.com/docker.io/library/busybox:1".to_owned(),
            repository: "busybox".to_owned(),
            tag: "latest".to_owned(),
        }));
    }

    #[tokio::test]
    async fn tag_and_inspect_errors_are_reported() {
        let backend = RecordingBackend::default();
        backend.set_tag_error("tag failed");
        let error = prepull_host_image(
            &backend,
            "registry.example.com/docker.io/library/busybox:1",
            "busybox:1",
            None,
            options(),
        )
        .await
        .expect_err("tag failed");
        assert!(error.to_string().contains("tag failed"), "{error}");

        let backend = RecordingBackend::default();
        backend.set_inspect_error("inspect failed");
        let error = prepull_host_image(
            &backend,
            "registry.example.com/docker.io/library/busybox:1",
            "busybox:1",
            None,
            options(),
        )
        .await
        .expect_err("inspect failed");
        assert!(error.to_string().contains("inspect failed"), "{error}");
    }
}
