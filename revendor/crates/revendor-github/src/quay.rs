//! Quay registry tag existence queries.

use serde::Deserialize;

use crate::client::Client;
use crate::error::{GithubError, Result};
use crate::http::{endpoint, with_query};

/// Base URL of the Quay registry API.
const QUAY: &str = "https://quay.io";

/// A tag listing from the Quay API.
#[derive(Debug, Deserialize)]
struct RawTagList {
    #[serde(default)]
    tags: Vec<serde_json::Value>,
}

impl Client {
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
}
