//! Vendor-neutral upstream source clients and their registry.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::sync::Arc;

use async_trait::async_trait;
use revendor_core::{CommitInfo, ReleaseInfo, RepositoryId, SourcePlatform};

use crate::error::SourceError;

/// One upstream platform client.
#[async_trait]
pub trait SourceClient: Debug + Send + Sync {
    /// Returns the platform this client serves.
    #[must_use]
    fn platform(&self) -> SourcePlatform;

    /// Lists up to `pages` pages of releases, newest first.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError`] when the upstream API cannot be read.
    async fn releases(
        &self,
        source: &RepositoryId,
        pages: usize,
    ) -> Result<Vec<ReleaseInfo>, SourceError>;

    /// Fetches a single release by tag.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError`] when the upstream API cannot be read.
    async fn release(&self, source: &RepositoryId, tag: &str) -> Result<ReleaseInfo, SourceError>;

    /// Returns the issue or pull request numbers from `numbers` that exist in
    /// `source`.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError`] when the upstream API cannot be read.
    async fn existing_issue_numbers(
        &self,
        source: &RepositoryId,
        numbers: &BTreeSet<u64>,
    ) -> Result<BTreeSet<u64>, SourceError>;

    /// Resolves a revision to the commit it points at.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError`] when the upstream API cannot be read.
    async fn resolve_commit(
        &self,
        source: &RepositoryId,
        rev: &str,
    ) -> Result<CommitInfo, SourceError>;

    /// Returns the upstream blob id of a file at a revision.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError`] when the upstream API cannot be read.
    async fn file_blob_sha(
        &self,
        source: &RepositoryId,
        path: &str,
        rev: &str,
    ) -> Result<String, SourceError>;

    /// Fetches a blob by its upstream id.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError`] when the upstream API cannot be read.
    async fn blob(&self, source: &RepositoryId, sha: &str) -> Result<Vec<u8>, SourceError>;

    /// Downloads a release asset by its platform-specific id.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError`] when the upstream API cannot be read or the
    /// body exceeds `max_bytes`.
    async fn download_asset(
        &self,
        source: &RepositoryId,
        asset_id: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, SourceError>;
}

/// A registry of source clients keyed by platform.
#[derive(Debug, Default)]
pub struct SourceRegistry {
    clients: BTreeMap<SourcePlatform, Arc<dyn SourceClient>>,
}

impl SourceRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a client, replacing any previous client for its platform.
    pub fn insert(&mut self, client: Arc<dyn SourceClient>) -> Option<Arc<dyn SourceClient>> {
        self.clients.insert(client.platform(), client)
    }

    /// Returns the client for a repository's platform.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError::UnsupportedPlatform`] when no client is
    /// registered for the platform.
    pub fn client(&self, source: &RepositoryId) -> Result<Arc<dyn SourceClient>, SourceError> {
        self.clients
            .get(&source.platform())
            .cloned()
            .ok_or_else(|| SourceError::UnsupportedPlatform {
                platform: source.platform(),
            })
    }

    /// Returns the number of registered platforms.
    #[must_use]
    pub fn len(&self) -> usize {
        self.clients.len()
    }

    /// Returns whether no clients are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use async_trait::async_trait;
    use revendor_core::{CommitInfo, ReleaseInfo, RepositoryId, SourcePlatform};

    use super::{SourceClient, SourceRegistry};
    use crate::error::SourceError;

    #[derive(Debug)]
    struct FakeClient(SourcePlatform);

    #[async_trait]
    impl SourceClient for FakeClient {
        fn platform(&self) -> SourcePlatform {
            self.0
        }

        async fn releases(
            &self,
            _source: &RepositoryId,
            _pages: usize,
        ) -> Result<Vec<ReleaseInfo>, SourceError> {
            Ok(Vec::new())
        }

        async fn release(
            &self,
            _source: &RepositoryId,
            _tag: &str,
        ) -> Result<ReleaseInfo, SourceError> {
            Err(SourceError::NotFound("release".to_owned()))
        }

        async fn existing_issue_numbers(
            &self,
            _source: &RepositoryId,
            _numbers: &BTreeSet<u64>,
        ) -> Result<BTreeSet<u64>, SourceError> {
            Ok(BTreeSet::new())
        }

        async fn resolve_commit(
            &self,
            _source: &RepositoryId,
            _rev: &str,
        ) -> Result<CommitInfo, SourceError> {
            Err(SourceError::NotFound("commit".to_owned()))
        }

        async fn file_blob_sha(
            &self,
            _source: &RepositoryId,
            _path: &str,
            _rev: &str,
        ) -> Result<String, SourceError> {
            Err(SourceError::NotFound("file".to_owned()))
        }

        async fn blob(&self, _source: &RepositoryId, _sha: &str) -> Result<Vec<u8>, SourceError> {
            Err(SourceError::NotFound("blob".to_owned()))
        }

        async fn download_asset(
            &self,
            _source: &RepositoryId,
            _asset_id: &str,
            _max_bytes: u64,
        ) -> Result<Vec<u8>, SourceError> {
            Err(SourceError::NotFound("asset".to_owned()))
        }
    }

    #[test]
    fn resolves_a_registered_platform() -> Result<(), SourceError> {
        let mut registry = SourceRegistry::new();
        registry.insert(Arc::new(FakeClient(SourcePlatform::GitHub)));
        let source = RepositoryId::github("owner/name").expect("repository");
        let client = registry.client(&source)?;
        assert_eq!(client.platform(), SourcePlatform::GitHub);
        Ok(())
    }

    #[test]
    fn rejects_an_unregistered_platform() {
        let registry = SourceRegistry::new();
        let source =
            RepositoryId::try_new(SourcePlatform::GitLab, "owner/name").expect("repository");
        assert!(
            matches!(
                registry.client(&source),
                Err(SourceError::UnsupportedPlatform { .. })
            ),
            "a GitLab repository must be rejected when only GitHub is registered"
        );
    }
}
