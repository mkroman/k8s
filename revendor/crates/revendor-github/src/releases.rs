//! Release, commit, repository metadata, and registry queries.

use base64::Engine as _;
use jiff::Timestamp;
use revendor_core::{AssetInfo, CommitInfo, PullInfo, ReleaseInfo, RepositoryId};
use serde::Deserialize;

use crate::client::Client;
use crate::error::{GithubError, Result};
use crate::http::{API, endpoint, repo_endpoint, with_query};
use crate::source::repository_id;

/// Page size requested from the releases and pulls APIs.
pub(crate) const PER_PAGE: usize = 100;

/// Base URL of the Quay registry API.
const QUAY: &str = "https://quay.io";

/// A release as returned by the GitHub API.
#[derive(Debug, Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

/// Decodes a raw GitHub release page before it is cached as `ReleaseInfo`.
fn decode_release_page(bytes: &[u8]) -> Result<Vec<ReleaseInfo>> {
    let batch: Vec<RawRelease> = serde_json::from_slice(bytes)?;
    Ok(batch.into_iter().map(RawRelease::into_release).collect())
}

impl RawRelease {
    fn into_release(self) -> ReleaseInfo {
        let Self {
            tag_name,
            draft,
            prerelease,
            published_at,
            body,
            assets,
        } = self;
        ReleaseInfo {
            tag: tag_name,
            draft,
            prerelease,
            published_at: parse_timestamp(published_at.as_deref()),
            assets: assets.into_iter().map(RawAsset::into_asset).collect(),
            body,
        }
    }
}

/// A release asset as returned by the GitHub API.
#[derive(Debug, Deserialize)]
struct RawAsset {
    name: String,
    id: u64,
    #[serde(default)]
    digest: Option<String>,
    size: u64,
    #[serde(default)]
    created_at: Option<String>,
}

impl RawAsset {
    fn into_asset(self) -> AssetInfo {
        let Self {
            name,
            id,
            digest,
            size,
            created_at,
        } = self;
        AssetInfo {
            name,
            id,
            digest,
            size,
            created_at: parse_timestamp(created_at.as_deref()),
        }
    }
}

/// A commit as returned by the GitHub API.
#[derive(Debug, Deserialize)]
struct RawCommit {
    sha: String,
    commit: RawCommitDetail,
}

#[derive(Debug, Deserialize)]
struct RawCommitDetail {
    #[serde(default)]
    verification: RawVerification,
    committer: RawCommitter,
}

#[derive(Debug, Default, Deserialize)]
struct RawVerification {
    #[serde(default)]
    verified: bool,
}

#[derive(Debug, Deserialize)]
struct RawCommitter {
    date: String,
}

/// A file or directory entry from the contents API.
#[derive(Debug, Deserialize)]
struct RawContent {
    sha: String,
}

/// A blob returned by the Git Data API.
#[derive(Debug, Deserialize)]
struct RawBlob {
    content: String,
}

/// A pull request as returned by the GitHub API.
#[derive(Debug, Deserialize)]
struct RawPull {
    number: u64,
    head: RawPullHead,
    base: RawPullBase,
    title: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    mergeable: Option<bool>,
    #[serde(default)]
    mergeable_state: Option<String>,
}

impl RawPull {
    fn into_pull(self) -> PullInfo {
        PullInfo {
            number: self.number,
            head: self.head.reference,
            head_repo: self.head.repo.map(|repo| repo.full_name),
            base_ref: self.base.reference,
            title: self.title,
            draft: self.draft,
            mergeable: self.mergeable,
            merge_state_status: self.mergeable_state,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawPullHead {
    #[serde(rename = "ref")]
    reference: String,
    repo: Option<RawRepo>,
}

#[derive(Debug, Deserialize)]
struct RawPullBase {
    #[serde(rename = "ref")]
    reference: String,
}

#[derive(Debug, Deserialize)]
struct RawRepo {
    full_name: String,
}

/// A tag listing from the Quay API.
#[derive(Debug, Deserialize)]
struct RawTagList {
    #[serde(default)]
    tags: Vec<serde_json::Value>,
}

/// The authenticated user.
#[derive(Debug, Deserialize)]
struct RawUser {
    login: Option<String>,
}

impl Client {
    /// Lists up to `pages` pages of releases, newest first.
    ///
    /// Each page holds at most 100 releases and is served from the shared
    /// cache. Paging stops early when GitHub returns a short page and never
    /// exceeds `pages` requests.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when `repo` is not in `owner/name` form, a page
    /// URL cannot be built, or an API response cannot be read.
    pub async fn releases(&self, repo: &str, pages: usize) -> Result<Vec<ReleaseInfo>> {
        let source = repository_id(repo)?;
        self.cached_releases(&source, pages).await
    }

    /// Fetches one page of releases without consulting the cache.
    pub(crate) async fn fetch_release_page(
        &self,
        source: &RepositoryId,
        page: u32,
    ) -> Result<Vec<ReleaseInfo>> {
        let page_number = page.to_string();
        let per_page = PER_PAGE.to_string();
        let url = with_query(
            &repo_endpoint(source.locator(), &["releases"])?,
            &[
                ("per_page", per_page.as_str()),
                ("page", page_number.as_str()),
            ],
        )?;
        let bytes = self.get_bytes(&url).await?;
        decode_release_page(&bytes)
    }

    /// Fetches a single release by tag.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when `repo` is not in `owner/name` form, the tag
    /// URL cannot be built, or the API response cannot be read.
    pub async fn release(&self, repo: &str, tag: &str) -> Result<ReleaseInfo> {
        let source = repository_id(repo)?;
        self.cached_release(&source, tag).await
    }

    /// Fetches a single release without consulting the cache.
    pub(crate) async fn fetch_release(
        &self,
        source: &RepositoryId,
        tag: &str,
    ) -> Result<ReleaseInfo> {
        let url = repo_endpoint(source.locator(), &["releases", "tags", tag])?;
        let raw: RawRelease = self.get_json(&url).await?;
        Ok(raw.into_release())
    }

    /// Resolves a revision to the commit it points at.
    ///
    /// GitHub peels annotated tags, so the returned SHA is always the commit.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when `repo` is not in `owner/name` form, the
    /// commit URL cannot be built, the API response cannot be read, or GitHub
    /// reports a committer date that is not a valid timestamp.
    pub async fn resolve_commit(&self, repo: &str, rev: &str) -> Result<CommitInfo> {
        let source = repository_id(repo)?;
        self.cached_resolve_commit(&source, rev).await
    }

    /// Resolves a revision without consulting the cache.
    pub(crate) async fn fetch_commit(
        &self,
        source: &RepositoryId,
        rev: &str,
    ) -> Result<CommitInfo> {
        let url = repo_endpoint(source.locator(), &["commits", rev])?;
        let raw: RawCommit = self.get_json(&url).await?;
        let RawCommit {
            sha,
            commit:
                RawCommitDetail {
                    verification,
                    committer,
                },
        } = raw;
        let committed_at =
            committer
                .date
                .parse::<Timestamp>()
                .map_err(|_| GithubError::Timestamp {
                    value: committer.date,
                })?;
        Ok(CommitInfo {
            sha,
            verified: verification.verified,
            committed_at,
        })
    }

    /// Returns the Git blob SHA of a file at a revision.
    ///
    /// The contents API reports the same object id as the blob API. Its
    /// response is not used for the file body, which may be omitted for files
    /// larger than one megabyte.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when `repo` is not in `owner/name` form, the
    /// contents URL cannot be built, or the API response cannot be read.
    pub async fn file_blob_sha(&self, repo: &str, path: &str, rev: &str) -> Result<String> {
        let source = repository_id(repo)?;
        self.cached_file_blob_sha(&source, path, rev).await
    }

    /// Returns a file's Git blob SHA without consulting the cache.
    pub(crate) async fn fetch_file_blob_sha(
        &self,
        source: &RepositoryId,
        path: &str,
        rev: &str,
    ) -> Result<String> {
        let mut suffix = vec!["contents"];
        suffix.extend(path.split('/').filter(|part| !part.is_empty()));
        let url = with_query(&repo_endpoint(source.locator(), &suffix)?, &[("ref", rev)])?;
        let raw: RawContent = self.get_json(&url).await?;
        Ok(raw.sha)
    }

    /// Fetches and decodes a Git blob by SHA.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when `repo` is not in `owner/name` form, the blob
    /// URL cannot be built, the API response cannot be read, or the body is not
    /// valid base64.
    pub async fn blob(&self, repo: &str, sha: &str) -> Result<Vec<u8>> {
        let source = repository_id(repo)?;
        self.cached_blob(&source, sha).await
    }

    /// Fetches a Git blob without consulting the cache.
    pub(crate) async fn fetch_blob(&self, source: &RepositoryId, sha: &str) -> Result<Vec<u8>> {
        let url = repo_endpoint(source.locator(), &["git", "blobs", sha])?;
        let raw: RawBlob = self.get_json(&url).await?;
        decode_blob(&raw.content).map_err(|error| GithubError::Base64 {
            context: format!("blob {sha}"),
            message: error.to_string(),
        })
    }

    /// Reports whether a Quay repository already has a tag.
    ///
    /// A missing tag is not an error; callers use `false` to wait for an image
    /// to appear.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when the Quay URL cannot be built, the request
    /// fails, or a response other than `200` or `404` is returned.
    pub async fn quay_tag_exists(&self, repository: &str, tag: &str) -> Result<bool> {
        let mut segments = vec!["api", "v1", "repository"];
        segments.extend(repository.split('/').filter(|part| !part.is_empty()));
        segments.push("tag");
        // Keep the trailing slash the Quay API documents.
        segments.push("");
        let url = with_query(&endpoint(QUAY, &segments)?, &[("specificTag", tag)])?;
        let response = self
            .send_raw(
                &self.download,
                reqwest::Method::GET,
                &url,
                "application/json",
                None,
                crate::http::Auth::Anonymous,
            )
            .await?;
        let status = response.status();
        match status.as_u16() {
            200 => {
                let body = response.text().await?;
                let raw: RawTagList = serde_json::from_str(&body)?;
                Ok(!raw.tags.is_empty())
            }
            404 => Ok(false),
            _ => Err(GithubError::Http {
                status: status.as_u16(),
                url: crate::error::sanitize_url(&url),
            }),
        }
    }

    /// Lists open pull requests, up to the API's first page.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when the pull URL cannot be built or the API
    /// response cannot be read.
    pub async fn open_pulls(&self, repo: &str) -> Result<Vec<PullInfo>> {
        let per_page = PER_PAGE.to_string();
        let url = with_query(
            &repo_endpoint(repo, &["pulls"])?,
            &[("state", "open"), ("per_page", per_page.as_str())],
        )?;
        let raw: Vec<RawPull> = self.get_json(&url).await?;
        Ok(raw.into_iter().map(RawPull::into_pull).collect())
    }

    /// Returns a single pull request, including GitHub's computed mergeability.
    ///
    /// The list endpoint leaves `mergeable` and `mergeable_state` null, so the
    /// updater reads the individual pull request before deciding whether a
    /// branch needs to be regenerated.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when the pull URL cannot be built or the API
    /// response cannot be read.
    pub async fn pull(&self, repo: &str, number: u64) -> Result<PullInfo> {
        let number = number.to_string();
        let url = repo_endpoint(repo, &["pulls", number.as_str()])?;
        let raw: RawPull = self.get_json(&url).await?;
        Ok(raw.into_pull())
    }

    /// Returns the login of the user the configured token belongs to.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when the user URL cannot be built, the API
    /// response cannot be read, or the response has no login.
    pub async fn current_user(&self) -> Result<String> {
        let url = endpoint(API, &["user"])?;
        let raw: RawUser = self.get_json(&url).await?;
        raw.login
            .filter(|login| !login.is_empty())
            .ok_or(GithubError::MissingUser)
    }
}

/// Decodes the base64 body of a Git blob, ignoring line breaks.
fn decode_blob(content: &str) -> std::result::Result<Vec<u8>, base64::DecodeError> {
    let compact: String = content
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD.decode(compact)
}

/// Parses a GitHub timestamp, returning `None` when the value is malformed.
fn parse_timestamp(value: Option<&str>) -> Option<Timestamp> {
    value.and_then(|value| value.parse::<Timestamp>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64_blobs_with_line_breaks() -> std::result::Result<(), Box<dyn std::error::Error>>
    {
        let decoded = decode_blob("aGVs\nbG8=\r\n")?;
        assert_eq!(decoded, b"hello");
        assert!(decode_blob("not base64!").is_err());
        Ok(())
    }

    #[test]
    fn malformed_release_timestamps_become_none() {
        assert!(parse_timestamp(Some("not a timestamp")).is_none());
        assert!(parse_timestamp(None).is_none());
        assert!(parse_timestamp(Some("2026-01-02T03:04:05Z")).is_some());
    }
    #[test]
    fn maps_release_bodies() {
        let value = serde_json::json!({
            "tag_name": "v1.2.3",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-01-02T03:04:05Z",
            "body": "## Changes\n- fixed a thing",
            "assets": []
        });
        let raw: RawRelease = serde_json::from_value(value).expect("release");
        let release = raw.into_release();
        assert_eq!(release.body.as_deref(), Some("## Changes\n- fixed a thing"));
    }

    #[test]
    fn decodes_a_raw_release_page() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let value = serde_json::json!([
            {
                "tag_name": "v1.2.3",
                "draft": false,
                "prerelease": false,
                "published_at": "2026-01-02T03:04:05Z",
                "body": "notes",
                "assets": []
            }
        ]);
        let bytes = serde_json::to_vec(&value)?;
        let releases = decode_release_page(&bytes)?;
        assert_eq!(releases[0].tag, "v1.2.3");
        assert_eq!(releases[0].body.as_deref(), Some("notes"));
        Ok(())
    }

    #[test]
    fn maps_single_pull_mergeability() {
        let value = serde_json::json!({
            "number": 508,
            "head": {
                "ref": "vendor/cloudnative-pg",
                "repo": {"full_name": "mkroman/k8s"}
            },
            "base": {"ref": "main"},
            "title": "cloudnative-pg: Update to v1.30.2",
            "draft": false,
            "mergeable": false,
            "mergeable_state": "dirty"
        });
        let raw: RawPull = serde_json::from_value(value).expect("pull");
        let pull = raw.into_pull();
        assert_eq!(pull.mergeable, Some(false));
        assert_eq!(pull.merge_state_status.as_deref(), Some("dirty"));
        assert_eq!(pull.head_repo.as_deref(), Some("mkroman/k8s"));
        assert_eq!(pull.base_ref, "main");
    }
}
