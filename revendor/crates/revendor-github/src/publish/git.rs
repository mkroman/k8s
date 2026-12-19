//! Git Data API wire types, tree shaping and branch helpers.

use reqwest::Method;
use revendor_core::FileChange;
use serde::{Deserialize, Serialize};

use crate::client::Client;
use crate::error::{GithubError, Result};
use crate::http;

use super::pull;

/// A git ref as returned by the Git Data API.
#[derive(Debug, Deserialize)]
pub(super) struct RawRef {
    pub(super) object: RawRefObject,
}

#[derive(Debug, Deserialize)]
pub(super) struct RawRefObject {
    pub(super) sha: String,
}

/// A commit as returned by the Git Data API.
#[derive(Debug, Deserialize)]
pub(super) struct RawCommit {
    pub(super) tree: RawTreeRef,
}

#[derive(Debug, Deserialize)]
pub(super) struct RawTreeRef {
    pub(super) sha: String,
}

/// A response that only carries a created object id.
#[derive(Debug, Deserialize)]
pub(super) struct RawSha {
    pub(super) sha: String,
}

/// One entry in a Git Data API tree request.
#[derive(Debug, Serialize)]
pub(super) struct TreeEntry {
    path: String,
    mode: &'static str,
    #[serde(rename = "type")]
    kind: &'static str,
    sha: Option<String>,
}

/// Shapes a change set file operation as a tree entry.
///
/// Writes point at the blob just uploaded; deletes use a null SHA, which is how
/// the Git Data API removes a path from the base tree.
#[must_use]
pub(super) fn tree_entry(change: &FileChange, blob_sha: Option<&str>) -> TreeEntry {
    let sha = match change {
        FileChange::Write { .. } => blob_sha.map(str::to_owned),
        FileChange::Delete { .. } => None,
    };
    TreeEntry {
        path: change.path().to_owned(),
        mode: "100644",
        kind: "blob",
        sha,
    }
}

impl Client {
    /// Uploads one file body and returns its blob SHA.
    pub(super) async fn create_blob(&self, repo: &str, content_base64: &str) -> Result<String> {
        let url = http::repo_endpoint(repo, &["git", "blobs"])?;
        let body = serde_json::json!({
            "content": content_base64,
            "encoding": "base64",
        });
        let blob: RawSha = self.request_json(Method::POST, &url, Some(&body)).await?;
        Ok(blob.sha)
    }

    /// Creates the publish branch, or force-updates it when it belongs to an
    /// existing open pull request.
    ///
    /// No other branch is ever updated. A branch left over from a merged or
    /// abandoned pull request is reported to the operator instead.
    pub(super) async fn ensure_branch(
        &self,
        repo: &str,
        branch: &str,
        commit: &str,
        default_branch: &str,
    ) -> Result<()> {
        let url = http::repo_endpoint(repo, &["git", "refs"])?;
        let body = serde_json::json!({
            "ref": format!("refs/heads/{branch}"),
            "sha": commit,
        });
        let result: Result<RawRef> = self.request_json(Method::POST, &url, Some(&body)).await;
        match result {
            Ok(_) => Ok(()),
            Err(GithubError::Http { status: 422, .. }) => {
                let pulls = self.open_pulls(repo).await?;
                if pull::bot_pull(&pulls, repo, branch, default_branch).is_none() {
                    return Err(GithubError::BranchExists {
                        branch: branch.to_owned(),
                    });
                }
                let url = http::git_ref_endpoint(repo, &["git", "refs", "heads"], branch)?;
                let body = serde_json::json!({
                    "sha": commit,
                    "force": true,
                });
                let _: RawRef = self.request_json(Method::PATCH, &url, Some(&body)).await?;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use revendor_core::FileChange;

    #[test]
    fn shapes_tree_entries_for_writes_and_deletes() -> Result<(), Box<dyn Error>> {
        let write = FileChange::Write {
            path: "vendor/manifests/demo.yaml".to_owned(),
            sha256: "ignored".to_owned(),
            size: 1,
            content_base64: "AA==".to_owned(),
        };
        let value = serde_json::to_value(super::tree_entry(&write, Some("blob-sha")))?;
        assert_eq!(
            value,
            serde_json::json!({
                "path": "vendor/manifests/demo.yaml",
                "mode": "100644",
                "type": "blob",
                "sha": "blob-sha",
            })
        );

        let delete = FileChange::Delete {
            path: "vendor/manifests/old.yaml".to_owned(),
            sha256: "ignored".to_owned(),
        };
        let value = serde_json::to_value(super::tree_entry(&delete, Some("ignored")))?;
        assert_eq!(
            value,
            serde_json::json!({
                "path": "vendor/manifests/old.yaml",
                "mode": "100644",
                "type": "blob",
                "sha": null,
            })
        );
        Ok(())
    }
}
