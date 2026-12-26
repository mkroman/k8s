//! Host image pre-pull policy tests against the shared fake backend.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;

use astrarium_kube::cluster::{
    ClusterError, HostImageBackend, HostImagePullOptions, RegistryAuth, prepull_host_image,
};
use astrarium_test_support::{FakeHostImageBackend, HostImageCall};

fn auth() -> RegistryAuth {
    RegistryAuth::new("user", "secret")
}

const fn options() -> HostImagePullOptions {
    HostImagePullOptions {
        attempts: 3,
        initial_delay: Duration::ZERO,
        timeout: Duration::from_secs(60),
    }
}

#[tokio::test]
async fn pulls_through_the_mirror_tags_and_inspects_the_original() {
    let backend = FakeHostImageBackend::new();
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
            HostImageCall::Pull {
                image: "registry.example.com/docker.io/kindest/node:v1.37.0".to_owned(),
                authenticated: true,
            },
            HostImageCall::Tag {
                image: "registry.example.com/docker.io/kindest/node:v1.37.0".to_owned(),
                repository: "kindest/node".to_owned(),
                tag: "v1.37.0".to_owned(),
            },
            HostImageCall::Inspect {
                image: "kindest/node:v1.37.0".to_owned(),
            },
        ]
    );
}

#[tokio::test]
async fn retries_only_the_mirror_reference() {
    let backend = FakeHostImageBackend::new();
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
        .filter(|call| matches!(call, HostImageCall::Pull { .. }))
        .collect();
    assert_eq!(pulls.len(), 3);
    for call in pulls {
        assert!(matches!(
            call,
            HostImageCall::Pull { image, .. }
                if image == "registry.example.com/docker.io/kindest/node:v1.37.0"
        ));
    }
    assert!(matches!(
        calls.last(),
        Some(HostImageCall::Inspect { image }) if image == "kindest/node:v1.37.0"
    ));
}

#[tokio::test]
async fn stops_after_the_bounded_attempts_without_tagging() {
    let backend = FakeHostImageBackend::new();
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
    assert!(
        calls
            .iter()
            .all(|call| matches!(call, HostImageCall::Pull { .. }))
    );
}

#[tokio::test]
async fn already_mirror_prefixed_image_is_not_retagged() {
    let backend = FakeHostImageBackend::new();
    let reference = "registry.example.com/docker.io/kindest/node:v1.37.0";
    prepull_host_image(&backend, reference, reference, None, options())
        .await
        .expect("pre-pulled");
    assert_eq!(
        backend.calls(),
        vec![
            HostImageCall::Pull {
                image: reference.to_owned(),
                authenticated: false,
            },
            HostImageCall::Inspect {
                image: reference.to_owned(),
            },
        ]
    );
}

const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[tokio::test]
async fn already_mirror_prefixed_digest_only_image_is_pulled_and_inspected() {
    let backend = FakeHostImageBackend::new();
    let reference = format!("registry.example.com/docker.io/kindest/node@{DIGEST}");
    prepull_host_image(&backend, &reference, &reference, None, options())
        .await
        .expect("pre-pulled");
    assert_eq!(
        backend.calls(),
        vec![
            HostImageCall::Pull {
                image: reference.clone(),
                authenticated: false,
            },
            HostImageCall::Inspect { image: reference },
        ]
    );
}

#[tokio::test]
async fn already_mirror_prefixed_tag_at_digest_is_rejected() {
    let backend = FakeHostImageBackend::new();
    let mirror = format!("registry.example.com/docker.io/kindest/node@{DIGEST}");
    let original = format!("registry.example.com/docker.io/kindest/node:v1@{DIGEST}");
    let error = prepull_host_image(&backend, &mirror, &original, None, options())
        .await
        .expect_err("tag and digest cannot be retagged");
    assert!(error.to_string().contains("tag and a digest"), "{error}");
    assert_eq!(backend.calls().len(), 0);

    let error = prepull_host_image(&backend, &original, &original, None, options())
        .await
        .expect_err("tag and digest cannot be pulled directly");
    assert!(error.to_string().contains("tag and a digest"), "{error}");
    assert_eq!(backend.calls().len(), 0);
}

#[tokio::test]
async fn digest_only_tag_digest_and_invalid_references_fail_before_pulling() {
    let backend = FakeHostImageBackend::new();
    let mirror = format!("registry.example.com/docker.io/kindest/node@{DIGEST}");
    let error = prepull_host_image(
        &backend,
        &mirror,
        &format!("kindest/node@{DIGEST}"),
        None,
        options(),
    )
    .await
    .expect_err("digest-only reference");
    assert!(error.to_string().contains("digest-only"), "{error}");

    let error = prepull_host_image(
        &backend,
        &mirror,
        &format!("kindest/node:v1@{DIGEST}"),
        None,
        options(),
    )
    .await
    .expect_err("tag and digest reference");
    assert!(error.to_string().contains("tag and a digest"), "{error}");

    let error = prepull_host_image(&backend, "mirror/demo", "demo:", None, options())
        .await
        .expect_err("empty tag");
    assert!(error.to_string().contains("empty tag"), "{error}");
    assert_eq!(backend.calls().len(), 0);
}

#[tokio::test]
async fn untagged_original_is_tagged_as_latest() {
    let backend = FakeHostImageBackend::new();
    prepull_host_image(
        &backend,
        "registry.example.com/docker.io/library/busybox:1",
        "busybox",
        None,
        options(),
    )
    .await
    .expect("pre-pulled");
    assert!(backend.calls().contains(&HostImageCall::Tag {
        image: "registry.example.com/docker.io/library/busybox:1".to_owned(),
        repository: "busybox".to_owned(),
        tag: "latest".to_owned(),
    }));
}

#[tokio::test]
async fn tag_and_inspect_errors_are_reported() {
    let backend = FakeHostImageBackend::new();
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

    let backend = FakeHostImageBackend::new();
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

#[derive(Debug, Default)]
struct HangingBackend {
    calls: Mutex<Vec<&'static str>>,
}

#[async_trait]
impl HostImageBackend for HangingBackend {
    async fn pull(&self, _image: &str, _auth: Option<&RegistryAuth>) -> Result<(), ClusterError> {
        self.calls.lock().expect("state").push("pull");
        std::future::pending::<()>().await;
        Ok(())
    }

    async fn tag(&self, _image: &str, _repository: &str, _tag: &str) -> Result<(), ClusterError> {
        self.calls.lock().expect("state").push("tag");
        Ok(())
    }

    async fn inspect(&self, _image: &str) -> Result<(), ClusterError> {
        self.calls.lock().expect("state").push("inspect");
        Ok(())
    }
}

#[tokio::test]
async fn timed_out_pull_stream_is_bounded_and_retried() {
    let backend = HangingBackend::default();
    let options = HostImagePullOptions {
        attempts: 2,
        initial_delay: Duration::ZERO,
        timeout: Duration::from_millis(5),
    };
    let error = prepull_host_image(
        &backend,
        "registry.example.com/docker.io/library/busybox:1",
        "busybox:1",
        None,
        options,
    )
    .await
    .expect_err("pull timed out");
    assert!(error.to_string().contains("timed out"), "{error}");
    assert_eq!(*backend.calls.lock().expect("state"), vec!["pull", "pull"]);
}
