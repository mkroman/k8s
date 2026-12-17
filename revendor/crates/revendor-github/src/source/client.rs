//! The [`SourceClient`] implementation for GitHub.

use std::collections::BTreeSet;

use async_trait::async_trait;
use revendor_core::{CommitInfo, ReleaseInfo, RepositoryId, SourcePlatform};
use revendor_fetch::{SourceClient, SourceError};

use crate::client::Client;
use crate::error::{GithubError, Result as GithubResult};
use crate::http;

#[async_trait]
impl SourceClient for Client {
    fn platform(&self) -> SourcePlatform {
        SourcePlatform::GitHub
    }

    async fn releases(
        &self,
        source: &RepositoryId,
        pages: usize,
    ) -> Result<Vec<ReleaseInfo>, SourceError> {
        self.cached_releases(source, pages)
            .await
            .map_err(SourceError::from)
    }

    async fn release(&self, source: &RepositoryId, tag: &str) -> Result<ReleaseInfo, SourceError> {
        self.cached_release(source, tag)
            .await
            .map_err(SourceError::from)
    }

    async fn existing_issue_numbers(
        &self,
        source: &RepositoryId,
        numbers: &BTreeSet<u64>,
    ) -> Result<BTreeSet<u64>, SourceError> {
        self.cached_existing_issue_numbers(source, numbers)
            .await
            .map_err(SourceError::from)
    }

    async fn resolve_commit(
        &self,
        source: &RepositoryId,
        rev: &str,
    ) -> Result<CommitInfo, SourceError> {
        self.cached_resolve_commit(source, rev)
            .await
            .map_err(SourceError::from)
    }

    async fn file_blob_sha(
        &self,
        source: &RepositoryId,
        path: &str,
        rev: &str,
    ) -> Result<String, SourceError> {
        self.cached_file_blob_sha(source, path, rev)
            .await
            .map_err(SourceError::from)
    }

    async fn blob(&self, source: &RepositoryId, sha: &str) -> Result<Vec<u8>, SourceError> {
        self.cached_blob(source, sha)
            .await
            .map_err(SourceError::from)
    }

    async fn download_asset(
        &self,
        source: &RepositoryId,
        asset_id: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, SourceError> {
        let parsed_asset_id: u64 = asset_id.parse::<u64>().map_err(|error| {
            SourceError::Other(format!("invalid GitHub asset id {asset_id:?}: {error}"))
        })?;
        self.cached_download_asset(source, parsed_asset_id, max_bytes)
            .await
            .map_err(SourceError::from)
    }
}

/// Validates `repo` and turns it into a platform-qualified repository identity.
pub(crate) fn repository_id(repo: &str) -> GithubResult<RepositoryId> {
    http::repo_parts(repo)?;
    RepositoryId::github(repo).map_err(|_| GithubError::InvalidRepo {
        repo: repo.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use revendor_core::SourcePlatform;

    use crate::error::GithubError;

    #[test]
    fn repository_ids_keep_the_github_platform() {
        let source = super::repository_id("owner/name").expect("repository");
        assert_eq!(source.platform(), SourcePlatform::GitHub);
        assert_eq!(source.locator(), "owner/name");
        assert!(
            matches!(
                super::repository_id("owner"),
                Err(GithubError::InvalidRepo { .. })
            ),
            "a repository without a name must be rejected"
        );
        assert!(
            matches!(
                super::repository_id("owner/name/extra"),
                Err(GithubError::InvalidRepo { .. })
            ),
            "a repository with extra path segments must be rejected"
        );
    }
}
