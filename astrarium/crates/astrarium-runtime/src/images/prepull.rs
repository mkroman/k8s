//! Host image pre-pull orchestration through configured mirrors.

use std::collections::BTreeSet;

use tracing::{info, warn};

use super::ImageOperations;
use super::reference::{self, Mirror, redacted_url};
use crate::run::RunError;

/// Pre-pulls every explicit kind node image through its configured mirror.
///
/// Images whose upstream has no configured mirror are reported as failures
/// instead of falling back to a direct upstream pull. All failures are
/// collected and returned as one [`RunError::ImagePrepull`].
///
/// # Errors
///
/// Returns [`RunError::ImagePrepull`] when a node image is malformed, has no
/// mirror, or cannot be pulled, tagged or inspected.
pub(crate) async fn prepull_host_images(
    images: &BTreeSet<String>,
    mirrors: &[Mirror],
    operations: &dyn ImageOperations,
) -> Result<(), RunError> {
    let mut pulled = 0_usize;
    let mut failures = Vec::new();
    for image in images {
        match reference::resolve_image(image, mirrors) {
            Ok(Some(target)) => {
                let mirror_reference = match &target.mirror_reference {
                    Ok(reference) => reference,
                    Err(reason) => {
                        failures.push(format!("  - {image}: {reason}"));
                        continue;
                    }
                };
                match operations.prepull(&target).await {
                    Ok(()) => {
                        pulled += 1;
                        info!(
                            image = %image,
                            mirror = %mirror_reference,
                            "host image pre-pulled through the registry mirror"
                        );
                    }
                    Err(error) => failures.push(format!(
                        "  - {image} ({}): {error}",
                        redacted_url(&target.endpoint)
                    )),
                }
            }
            Ok(None) => failures.push(format!(
                "  - {image}: no registry mirror is configured for its upstream host; refusing a direct upstream pull"
            )),
            Err(reason) => failures.push(format!("  - {image}: {reason}")),
        }
    }
    if failures.is_empty() {
        info!(
            pulled,
            "host images are pre-pulled through the registry mirror"
        );
        return Ok(());
    }
    let error_count = failures.len();
    let lines = failures.join("\n");
    warn!(failures = error_count, pulled, "host image pre-pull failed");
    Err(RunError::ImagePrepull {
        count: error_count,
        failures: lines,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use astrarium_kube::cluster::ClusterError;
    use astrarium_suite::manifest::RegistryMirror;

    use super::*;
    use crate::images::{MirrorError, ResolvedImage};

    #[derive(Debug)]
    struct FakeOperations {
        calls: Mutex<Vec<(String, String)>>,
        fail_images: BTreeSet<String>,
    }

    impl FakeOperations {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail_images: BTreeSet::new(),
            }
        }

        fn failing(image: &str) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail_images: BTreeSet::from([image.to_owned()]),
            }
        }

        fn calls(&self) -> Vec<(String, String)> {
            self.calls.lock().expect("state").clone()
        }
    }

    #[async_trait::async_trait]
    impl ImageOperations for FakeOperations {
        async fn check_manifest(&self, _target: &ResolvedImage) -> Result<(), MirrorError> {
            Ok(())
        }

        async fn prepull(&self, target: &ResolvedImage) -> Result<(), ClusterError> {
            let mirror_reference = target
                .mirror_reference
                .clone()
                .map_err(ClusterError::Image)?;
            self.calls
                .lock()
                .expect("state")
                .push((target.image.clone(), mirror_reference));
            if self.fail_images.contains(&target.image) {
                Err(ClusterError::Image("pull failed".to_owned()))
            } else {
                Ok(())
            }
        }
    }

    fn mirrors() -> Vec<Mirror> {
        reference::expand_mirrors(
            &[RegistryMirror {
                upstream: "docker.io".to_owned(),
                endpoint: "https://registry.example.com/v2/docker.io".to_owned(),
                override_path: true,
                fallback: false,
            }],
            None,
        )
        .expect("mirrors")
    }

    #[tokio::test]
    async fn prepulls_node_images_through_mirror_without_double_prefix() {
        let operations = FakeOperations::new();
        let images = BTreeSet::from(["kindest/node:v1.37.0".to_owned()]);
        prepull_host_images(&images, &mirrors(), &operations)
            .await
            .expect("pre-pulled");
        assert_eq!(
            operations.calls(),
            vec![(
                "kindest/node:v1.37.0".to_owned(),
                "registry.example.com/docker.io/kindest/node:v1.37.0".to_owned(),
            )]
        );

        let prefixed =
            BTreeSet::from(["registry.example.com/docker.io/kindest/node:v1.37.0".to_owned()]);
        let operations = FakeOperations::new();
        prepull_host_images(&prefixed, &mirrors(), &operations)
            .await
            .expect("pre-pulled");
        assert_eq!(
            operations.calls(),
            vec![(
                "registry.example.com/docker.io/kindest/node:v1.37.0".to_owned(),
                "registry.example.com/docker.io/kindest/node:v1.37.0".to_owned(),
            )]
        );
    }

    #[tokio::test]
    async fn single_label_endpoint_fails_without_calling_the_backend() {
        let operations = FakeOperations::new();
        let images = BTreeSet::from(["kindest/node:v1.37.0".to_owned()]);
        let mirrors = reference::expand_mirrors(
            &[RegistryMirror {
                upstream: "docker.io".to_owned(),
                endpoint: "http://registry".to_owned(),
                override_path: true,
                fallback: false,
            }],
            None,
        )
        .expect("mirrors");
        let error = prepull_host_images(&images, &mirrors, &operations)
            .await
            .expect_err("single-label endpoint is not Docker-compatible");
        let RunError::ImagePrepull { count, failures } = error else {
            panic!("unexpected error: {error:?}");
        };
        assert_eq!(count, 1);
        assert!(
            failures.contains("cannot be used for host image pulls"),
            "{failures}"
        );
        assert_eq!(operations.calls().len(), 0);
    }

    #[tokio::test]
    async fn refuses_unmirrored_images_and_aggregates_failures() {
        let operations = FakeOperations::new();
        let images = BTreeSet::from(["example.test/node:v1".to_owned()]);
        let error = prepull_host_images(&images, &mirrors(), &operations)
            .await
            .expect_err("missing mirror");
        let RunError::ImagePrepull { count, failures } = error else {
            panic!("unexpected error: {error:?}");
        };
        assert_eq!(count, 1);
        assert!(failures.contains("example.test/node:v1"), "{failures}");
        assert!(
            failures.contains("refusing a direct upstream pull"),
            "{failures}"
        );
        assert_eq!(operations.calls().len(), 0);

        let operations = FakeOperations::failing("ghcr.io/org/node:1");
        let images = BTreeSet::from([
            "ghcr.io/org/node:1".to_owned(),
            "kindest/node:v1".to_owned(),
        ]);
        let mirrors = reference::expand_mirrors(
            &[
                RegistryMirror {
                    upstream: "docker.io".to_owned(),
                    endpoint: "https://registry.example.com/v2/docker.io".to_owned(),
                    override_path: true,
                    fallback: false,
                },
                RegistryMirror {
                    upstream: "ghcr.io".to_owned(),
                    endpoint: "https://registry.example.com/v2/ghcr.io".to_owned(),
                    override_path: true,
                    fallback: false,
                },
            ],
            None,
        )
        .expect("mirrors");
        let error = prepull_host_images(&images, &mirrors, &operations)
            .await
            .expect_err("one image failed");
        let RunError::ImagePrepull { count, failures } = error else {
            panic!("unexpected error: {error:?}");
        };
        assert_eq!(count, 1);
        assert!(failures.contains("ghcr.io/org/node:1"), "{failures}");
        assert_eq!(operations.calls().len(), 2);
    }
}
