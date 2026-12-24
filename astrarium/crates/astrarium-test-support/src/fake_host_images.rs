//! A scripted host-image backend for pre-pull orchestration tests.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use async_trait::async_trait;

use astrarium_kube::cluster::{ClusterError, HostImageBackend, RegistryAuth};

/// One recorded operation on [`FakeHostImageBackend`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostImageCall {
    /// A pull of an image reference.
    Pull {
        /// The pulled image reference.
        image: String,
        /// Whether credentials were passed.
        authenticated: bool,
    },
    /// A tag operation from an image to a repository and tag.
    Tag {
        /// The source image reference.
        image: String,
        /// The target repository.
        repository: String,
        /// The target tag.
        tag: String,
    },
    /// An inspect of an image reference.
    Inspect {
        /// The inspected image reference.
        image: String,
    },
}

/// An in-memory [`HostImageBackend`] that records operations and fails on
/// scripted pulls, tags or inspections.
#[derive(Debug, Default)]
pub struct FakeHostImageBackend {
    state: Mutex<FakeHostImageState>,
}

#[derive(Debug, Default)]
struct FakeHostImageState {
    calls: Vec<HostImageCall>,
    pull_errors: VecDeque<String>,
    tag_error: Option<String>,
    inspect_error: Option<String>,
}

impl FakeHostImageBackend {
    /// Creates an empty backend whose operations succeed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues an error for the next pull attempt.
    pub fn push_pull_error(&self, message: impl Into<String>) {
        self.lock().pull_errors.push_back(message.into());
    }

    /// Makes tag operations return `message`.
    pub fn set_tag_error(&self, message: impl Into<String>) {
        self.lock().tag_error = Some(message.into());
    }

    /// Makes inspect operations return `message`.
    pub fn set_inspect_error(&self, message: impl Into<String>) {
        self.lock().inspect_error = Some(message.into());
    }

    /// Returns every recorded operation in order.
    #[must_use]
    pub fn calls(&self) -> Vec<HostImageCall> {
        self.lock().calls.clone()
    }

    fn lock(&self) -> MutexGuard<'_, FakeHostImageState> {
        self.state
            .lock()
            .expect("host image backend mutex poisoned")
    }
}

#[async_trait]
impl HostImageBackend for FakeHostImageBackend {
    async fn pull(&self, image: &str, auth: Option<&RegistryAuth>) -> Result<(), ClusterError> {
        let error = {
            let mut state = self.lock();
            state.calls.push(HostImageCall::Pull {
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
            let mut state = self.lock();
            state.calls.push(HostImageCall::Tag {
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
            let mut state = self.lock();
            state.calls.push(HostImageCall::Inspect {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_calls_and_consumes_scripted_errors() {
        let backend = FakeHostImageBackend::new();
        backend.push_pull_error("transient");
        let _ = futures::executor::block_on(backend.pull("mirror/demo:v1", None))
            .expect_err("scripted failure");
        futures::executor::block_on(backend.pull("mirror/demo:v1", None)).expect("success");
        let calls = backend.calls();
        assert_eq!(calls.len(), 2);
        assert!(matches!(
            &calls[0],
            HostImageCall::Pull { image, authenticated: false } if image == "mirror/demo:v1"
        ));
    }
}
