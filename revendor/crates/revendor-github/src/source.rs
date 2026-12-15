//! Cache-backed [`SourceClient`] reads for GitHub.
//!
//! Every read first consults the shared cache under a platform-qualified key.
//! Cache misses call the corresponding `fetch_*` method, which talks to the
//! GitHub API. Writes such as [`Client::publish`](crate::Client::publish) never
//! consult the cache.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;

use async_trait::async_trait;
use revendor_core::{CommitInfo, ReleaseInfo, RepositoryId, SourcePlatform};
use revendor_fetch::{CacheError, CacheKey, CachePolicy, ObjectId, SourceClient, SourceError};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::client::Client;
use crate::error::{GithubError, Result};
use crate::http::repo_parts;
use crate::issues::{IssueDetails, canonical_issue_numbers};
use crate::releases::PER_PAGE;

impl Client {
    /// Fetches a JSON-serializable value through the shared cache.
    ///
    /// Cache hits decode the stored bytes directly; misses call `fetch` and
    /// serialize its value into the cache. Cache backend failures are mapped
    /// with [`cache_failure`] and upstream errors pass through unchanged.
    async fn cached_json<T, F, Fut>(
        &self,
        key: CacheKey,
        policy: CachePolicy,
        fetch: F,
    ) -> Result<T>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<T>> + Send,
    {
        let object = self
            .cache
            .get_or_fetch(key, policy, || async move {
                let value = fetch().await?;
                serde_json::to_vec(&value).map_err(GithubError::from)
            })
            .await
            .map_err(cache_failure)?;
        Ok(serde_json::from_slice(object.bytes.as_ref())?)
    }

    /// Lists up to `pages` pages of releases, caching each page separately.
    pub(crate) async fn cached_releases(
        &self,
        source: &RepositoryId,
        pages: usize,
    ) -> Result<Vec<ReleaseInfo>> {
        let mut releases = Vec::new();
        let pages = u32::try_from(pages).unwrap_or(u32::MAX);
        for page in 1..=pages {
            let key = CacheKey::new(
                source.clone(),
                ObjectId::ReleasePage {
                    page,
                    per_page: 100,
                },
            );
            let batch: Vec<ReleaseInfo> = self
                .cached_json(key, CachePolicy::RunSnapshot, || {
                    self.fetch_release_page(source, page)
                })
                .await?;
            let short = batch.len() < PER_PAGE;
            releases.extend(batch);
            if short {
                break;
            }
        }
        Ok(releases)
    }

    /// Fetches one release by tag, caching it for the current run.
    pub(crate) async fn cached_release(
        &self,
        source: &RepositoryId,
        tag: &str,
    ) -> Result<ReleaseInfo> {
        let key = CacheKey::new(
            source.clone(),
            ObjectId::Release {
                tag: tag.to_owned(),
            },
        );
        self.cached_json(key, CachePolicy::RunSnapshot, || {
            self.fetch_release(source, tag)
        })
        .await
    }

    /// Returns details for the issue or pull request numbers that exist,
    /// caching the batch for the current run.
    pub(crate) async fn cached_issue_details(
        &self,
        source: &RepositoryId,
        numbers: &BTreeSet<u64>,
    ) -> Result<BTreeMap<u64, IssueDetails>> {
        let numbers = canonical_issue_numbers(numbers);
        if numbers.is_empty() {
            return Ok(BTreeMap::new());
        }
        let key = CacheKey::new(
            source.clone(),
            ObjectId::IssueNumbers {
                numbers: numbers.clone(),
            },
        );
        let details: Vec<IssueDetails> = self
            .cached_json(key, CachePolicy::RunSnapshot, || async {
                let details = self.fetch_issue_details(source, &numbers).await?;
                Ok(details.into_values().collect())
            })
            .await?;
        Ok(details
            .into_iter()
            .map(|details| (details.number, details))
            .collect())
    }

    /// Returns which issue or pull request numbers exist, caching the batch for
    /// the current run.
    pub(crate) async fn cached_existing_issue_numbers(
        &self,
        source: &RepositoryId,
        numbers: &BTreeSet<u64>,
    ) -> Result<BTreeSet<u64>> {
        Ok(self
            .cached_issue_details(source, numbers)
            .await?
            .into_keys()
            .collect())
    }

    /// Resolves a revision to a commit, caching it for the current run.
    pub(crate) async fn cached_resolve_commit(
        &self,
        source: &RepositoryId,
        rev: &str,
    ) -> Result<CommitInfo> {
        let key = CacheKey::new(
            source.clone(),
            ObjectId::Revision {
                rev: rev.to_owned(),
            },
        );
        self.cached_json(key, CachePolicy::RunSnapshot, || {
            self.fetch_commit(source, rev)
        })
        .await
    }

    /// Returns a file's blob id, caching immutable commit-addressed entries.
    pub(crate) async fn cached_file_blob_sha(
        &self,
        source: &RepositoryId,
        path: &str,
        rev: &str,
    ) -> Result<String> {
        let (key, policy) = file_cache_entry(source, path, rev);
        self.cached_json(key, policy, || self.fetch_file_blob_sha(source, path, rev))
            .await
    }

    /// Fetches a content-addressed blob through the immutable cache.
    pub(crate) async fn cached_blob(&self, source: &RepositoryId, sha: &str) -> Result<Vec<u8>> {
        let key = CacheKey::new(
            source.clone(),
            ObjectId::Blob {
                digest: sha.to_owned(),
            },
        );
        let object = self
            .cache
            .get_or_fetch(key, CachePolicy::Immutable, || self.fetch_blob(source, sha))
            .await
            .map_err(cache_failure)?;
        Ok(object.bytes.to_vec())
    }

    /// Downloads a release asset through the immutable cache.
    ///
    /// The caller's size limit is enforced both while downloading and after a
    /// cache hit, so a larger earlier caller cannot bypass a later limit.
    pub(crate) async fn cached_download_asset(
        &self,
        source: &RepositoryId,
        asset_id: u64,
        max_bytes: u64,
    ) -> Result<Vec<u8>> {
        let key = CacheKey::new(
            source.clone(),
            ObjectId::ReleaseAsset {
                id: asset_id.to_string(),
            },
        );
        let object = self
            .cache
            .get_or_fetch(key, CachePolicy::Immutable, || {
                self.fetch_asset(source, asset_id, max_bytes)
            })
            .await
            .map_err(cache_failure)?;
        let length = u64::try_from(object.bytes.len()).unwrap_or(u64::MAX);
        if length > max_bytes {
            return Err(GithubError::AssetTooLarge { limit: max_bytes });
        }
        Ok(object.bytes.to_vec())
    }
}

#[async_trait]
impl SourceClient for Client {
    fn platform(&self) -> SourcePlatform {
        SourcePlatform::GitHub
    }

    async fn releases(
        &self,
        source: &RepositoryId,
        pages: usize,
    ) -> std::result::Result<Vec<ReleaseInfo>, SourceError> {
        self.cached_releases(source, pages)
            .await
            .map_err(SourceError::from)
    }

    async fn release(
        &self,
        source: &RepositoryId,
        tag: &str,
    ) -> std::result::Result<ReleaseInfo, SourceError> {
        self.cached_release(source, tag)
            .await
            .map_err(SourceError::from)
    }

    async fn existing_issue_numbers(
        &self,
        source: &RepositoryId,
        numbers: &BTreeSet<u64>,
    ) -> std::result::Result<BTreeSet<u64>, SourceError> {
        self.cached_existing_issue_numbers(source, numbers)
            .await
            .map_err(SourceError::from)
    }

    async fn resolve_commit(
        &self,
        source: &RepositoryId,
        rev: &str,
    ) -> std::result::Result<CommitInfo, SourceError> {
        self.cached_resolve_commit(source, rev)
            .await
            .map_err(SourceError::from)
    }

    async fn file_blob_sha(
        &self,
        source: &RepositoryId,
        path: &str,
        rev: &str,
    ) -> std::result::Result<String, SourceError> {
        self.cached_file_blob_sha(source, path, rev)
            .await
            .map_err(SourceError::from)
    }

    async fn blob(
        &self,
        source: &RepositoryId,
        sha: &str,
    ) -> std::result::Result<Vec<u8>, SourceError> {
        self.cached_blob(source, sha)
            .await
            .map_err(SourceError::from)
    }

    async fn download_asset(
        &self,
        source: &RepositoryId,
        asset_id: &str,
        max_bytes: u64,
    ) -> std::result::Result<Vec<u8>, SourceError> {
        let asset_id = asset_id.parse::<u64>().map_err(|error| {
            SourceError::Other(format!("invalid GitHub asset id {asset_id:?}: {error}"))
        })?;
        self.cached_download_asset(source, asset_id, max_bytes)
            .await
            .map_err(SourceError::from)
    }
}

/// Validates `repo` and turns it into a platform-qualified repository identity.
pub(crate) fn repository_id(repo: &str) -> Result<RepositoryId> {
    repo_parts(repo)?;
    RepositoryId::github(repo).map_err(|_| GithubError::InvalidRepo {
        repo: repo.to_owned(),
    })
}

/// Selects the cache key and policy for a file addressed by revision.
///
/// A full commit id can never resolve to different bytes, so those entries are
/// immutable. Tags and branches are re-resolved for every run.
fn file_cache_entry(source: &RepositoryId, path: &str, rev: &str) -> (CacheKey, CachePolicy) {
    let policy = if is_full_commit_id(rev) {
        CachePolicy::Immutable
    } else {
        CachePolicy::RunSnapshot
    };
    let key = CacheKey::new(
        source.clone(),
        ObjectId::FileAtRevision {
            commit: rev.to_owned(),
            path: path.to_owned(),
        },
    );
    (key, policy)
}

/// Returns whether `rev` is a full 40-character hexadecimal commit id.
fn is_full_commit_id(rev: &str) -> bool {
    rev.len() == 40 && rev.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Converts a shared-cache failure into the client's error type.
///
/// Backend failures keep their diagnostic message; upstream fetch errors are
/// returned unchanged so HTTP statuses and redirect errors survive the cache.
fn cache_failure(error: CacheError<GithubError>) -> GithubError {
    match error {
        CacheError::Fetch(error) => error,
        CacheError::Store(error) => GithubError::Cache(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use revendor_fetch::{CacheHandle, ImmutableCache};

    use super::*;

    fn repository() -> RepositoryId {
        RepositoryId::github("owner/name").expect("repository")
    }

    #[tokio::test]
    async fn cached_json_round_trips_and_reuses_cached_values() -> Result<()> {
        let cache = Arc::new(ImmutableCache::new());
        let client = Client::new(None, CacheHandle::enabled(cache))?;
        let source = repository();
        let key = CacheKey::new(
            source,
            ObjectId::Release {
                tag: "v1.2.3".to_owned(),
            },
        );
        let calls = AtomicUsize::new(0);
        for _ in 0..2 {
            let value: String = client
                .cached_json(key.clone(), CachePolicy::RunSnapshot, || async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok("release".to_owned())
                })
                .await?;
            assert_eq!(value, "release");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[test]
    fn recognizes_only_full_hex_commit_ids() {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        assert!(is_full_commit_id(sha));
        assert!(is_full_commit_id(
            "0123456789ABCDEF0123456789ABCDEF01234567"
        ));
        assert!(!is_full_commit_id("v1.2.3"));
        assert!(!is_full_commit_id("main"));
        assert!(!is_full_commit_id(""));
        assert!(!is_full_commit_id(&sha[..39]));
        assert!(!is_full_commit_id(&"g".repeat(40)));
    }

    #[test]
    fn commit_addressed_files_are_immutable() {
        let source = repository();
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let (key, policy) = file_cache_entry(&source, "vendor/manifests/demo.yaml", sha);
        assert_eq!(policy, CachePolicy::Immutable);
        assert_eq!(key.source(), &source);
        assert_eq!(
            key.object(),
            &ObjectId::FileAtRevision {
                commit: sha.to_owned(),
                path: "vendor/manifests/demo.yaml".to_owned(),
            }
        );

        let (_, policy) = file_cache_entry(&source, "vendor/manifests/demo.yaml", "v1.2.3");
        assert_eq!(policy, CachePolicy::RunSnapshot);
        let (_, policy) = file_cache_entry(&source, "vendor/manifests/demo.yaml", "main");
        assert_eq!(policy, CachePolicy::RunSnapshot);
    }

    #[test]
    fn repository_ids_keep_the_github_platform() {
        let source = repository_id("owner/name").expect("repository");
        assert_eq!(source.platform(), SourcePlatform::GitHub);
        assert_eq!(source.locator(), "owner/name");
        assert!(matches!(
            repository_id("owner"),
            Err(GithubError::InvalidRepo { .. })
        ));
        assert!(matches!(
            repository_id("owner/name/extra"),
            Err(GithubError::InvalidRepo { .. })
        ));
    }
}
