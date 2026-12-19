//! Pull request and authenticated user queries.

use revendor_core::PullInfo;
use serde::Deserialize;

use crate::client::Client;
use crate::error::{GithubError, Result};
use crate::http::{self, API};
use crate::releases::PER_PAGE;

/// A pull request as returned by the GitHub API.
#[derive(Debug, Deserialize)]
struct RawPull {
    number: u64,
    head: RawPullHead,
    base: RawPullBase,
    title: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    mergeable: Option<bool>,
    mergeable_state: Option<String>,
}

impl RawPull {
    #[must_use]
    fn into_pull(self) -> PullInfo {
        PullInfo {
            number: self.number,
            head: self.head.reference,
            head_repo: self.head.repo.map(|repo| repo.full_name),
            base_ref: self.base.reference,
            title: self.title,
            body: self.body,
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

/// The authenticated user.
#[derive(Debug, Deserialize)]
struct RawUser {
    login: Option<String>,
}

impl Client {
    /// Lists open pull requests, up to the API's first page.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when the pull URL cannot be built or the API
    /// response cannot be read.
    pub async fn open_pulls(&self, repo: &str) -> Result<Vec<PullInfo>> {
        let per_page = PER_PAGE.to_string();
        let url = http::with_query(
            &http::repo_endpoint(repo, &["pulls"])?,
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
        let url = http::repo_endpoint(repo, &["pulls", number.as_str()])?;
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
        let url = http::endpoint(API, &["user"])?;
        let raw: RawUser = self.get_json(&url).await?;
        raw.login
            .filter(|login| !login.is_empty())
            .ok_or(GithubError::MissingUser)
    }
}

#[cfg(test)]
mod tests {
    use super::RawPull;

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
