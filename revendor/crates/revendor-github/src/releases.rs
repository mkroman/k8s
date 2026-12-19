//! Release listing and per-tag release lookups.

use jiff::Timestamp;
use revendor_core::{AssetInfo, ReleaseInfo, RepositoryId};
use serde::Deserialize;

use crate::client::Client;
use crate::error::Result;
use crate::http;
use crate::source;

/// Page size requested from the releases and pulls APIs.
pub(crate) const PER_PAGE: usize = 100;

/// A release as returned by the GitHub API.
#[derive(Debug, Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    published_at: Option<String>,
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
    #[must_use]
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
    digest: Option<String>,
    size: u64,
    created_at: Option<String>,
}

impl RawAsset {
    #[must_use]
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

impl Client {
    /// Lists up to `pages` pages of releases, newest first.
    ///
    /// Each page holds at most 100 releases and is served from the shared
    /// cache. Paging stops early when GitHub returns a short page and never
    /// exceeds `pages` requests.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`](crate::GithubError) when `repo` is not in
    /// `owner/name` form, a page URL cannot be built, or an API response cannot
    /// be read.
    pub async fn releases(&self, repo: &str, pages: usize) -> Result<Vec<ReleaseInfo>> {
        let source = source::repository_id(repo)?;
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
        let url = http::with_query(
            &http::repo_endpoint(source.locator(), &["releases"])?,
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
    /// Returns [`GithubError`](crate::GithubError) when `repo` is not in
    /// `owner/name` form, the tag URL cannot be built, or the API response
    /// cannot be read.
    pub async fn release(&self, repo: &str, tag: &str) -> Result<ReleaseInfo> {
        let source = source::repository_id(repo)?;
        self.cached_release(&source, tag).await
    }

    /// Fetches a single release without consulting the cache.
    pub(crate) async fn fetch_release(
        &self,
        source: &RepositoryId,
        tag: &str,
    ) -> Result<ReleaseInfo> {
        let url = http::repo_endpoint(source.locator(), &["releases", "tags", tag])?;
        let raw: RawRelease = self.get_json(&url).await?;
        Ok(raw.into_release())
    }
}

/// Parses a GitHub timestamp, returning `None` when the value is malformed.
#[must_use]
fn parse_timestamp(value: Option<&str>) -> Option<Timestamp> {
    value.and_then(|value| value.parse::<Timestamp>().ok())
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::RawRelease;

    #[test]
    fn malformed_release_timestamps_become_none() {
        assert!(
            super::parse_timestamp(Some("not a timestamp")).is_none(),
            "malformed timestamps should be ignored"
        );
        assert!(
            super::parse_timestamp(None).is_none(),
            "an absent timestamp should stay absent"
        );
        assert!(
            super::parse_timestamp(Some("2026-01-02T03:04:05Z")).is_some(),
            "valid RFC 3339 timestamps should parse"
        );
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
    fn decodes_a_raw_release_page() -> Result<(), Box<dyn Error>> {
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
        let releases = super::decode_release_page(&bytes)?;
        assert_eq!(releases[0].tag, "v1.2.3");
        assert_eq!(releases[0].body.as_deref(), Some("notes"));
        Ok(())
    }
}
