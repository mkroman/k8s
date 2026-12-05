//! Publishing change sets as branches and pull requests through the Git Data
//! API. No local git repository or `gh` binary is involved.

use reqwest::Method;
use revendor_core::{ChangeSet, FileChange, PullInfo};
use serde::{Deserialize, Serialize};

use crate::client::Client;
use crate::error::{GithubError, Result};
use crate::http::{git_ref_endpoint, repo_endpoint};

/// Result of publishing a change set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishOutcome {
    /// Branch the change set was pushed to.
    pub branch: String,
    /// Pull request number.
    pub pr_number: u64,
    /// Pull request URL.
    pub pr_url: String,
    /// Whether a new pull request was opened.
    pub created: bool,
}

/// A git ref as returned by the Git Data API.
#[derive(Debug, Deserialize)]
struct RawRef {
    object: RawRefObject,
}

#[derive(Debug, Deserialize)]
struct RawRefObject {
    sha: String,
}

/// A commit as returned by the Git Data API.
#[derive(Debug, Deserialize)]
struct RawCommit {
    tree: RawTreeRef,
}

#[derive(Debug, Deserialize)]
struct RawTreeRef {
    sha: String,
}

/// A response that only carries a created object id.
#[derive(Debug, Deserialize)]
struct RawSha {
    sha: String,
}

/// A pull request as returned after creating or updating it.
#[derive(Debug, Deserialize)]
struct RawPull {
    number: u64,
    #[serde(default)]
    html_url: Option<String>,
}

impl RawPull {
    fn into_outcome(self, branch: String, created: bool) -> Result<PublishOutcome> {
        let pr_url = self.html_url.filter(|url| !url.is_empty()).ok_or_else(|| {
            GithubError::MissingField {
                context: "pull request".to_owned(),
                field: "html_url".to_owned(),
            }
        })?;
        Ok(PublishOutcome {
            branch,
            pr_number: self.number,
            pr_url,
            created,
        })
    }
}

/// One entry in a Git Data API tree request.
#[derive(Debug, Serialize)]
struct TreeEntry {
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
fn tree_entry(change: &FileChange, blob_sha: Option<&str>) -> TreeEntry {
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
    /// Publishes a change set to `vendor/{component}` and opens or updates its
    /// pull request.
    ///
    /// The default branch is read once to establish the base tree and again
    /// immediately before the commit is created. If it moved in between, the
    /// operation aborts before creating any ref so a concurrent merge cannot be
    /// reverted.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when the change set has no base commit, the
    /// default branch moved while publishing, an API request fails, or a blob,
    /// tree, commit, ref or pull request cannot be created or updated.
    pub async fn publish(
        &self,
        repo: &str,
        default_branch: &str,
        changeset: &ChangeSet,
    ) -> Result<PublishOutcome> {
        if changeset.base.is_empty() {
            return Err(GithubError::MissingBase);
        }
        let base_url = git_ref_endpoint(repo, &["git", "ref", "heads"], default_branch)?;
        let base_ref: RawRef = self.get_json(&base_url).await?;
        let base = base_ref.object.sha;
        if changeset.base != base {
            return Err(GithubError::BranchMoved {
                branch: default_branch.to_owned(),
            });
        }

        let commit_url = repo_endpoint(repo, &["git", "commits", base.as_str()])?;
        let base_commit: RawCommit = self.get_json(&commit_url).await?;
        let base_tree = base_commit.tree.sha;

        let mut entries = Vec::with_capacity(changeset.files.len());
        for change in &changeset.files {
            let entry = match change {
                FileChange::Write { content_base64, .. } => {
                    let blob_sha = self.create_blob(repo, content_base64).await?;
                    tree_entry(change, Some(&blob_sha))
                }
                FileChange::Delete { .. } => tree_entry(change, None),
            };
            entries.push(entry);
        }

        let tree_body = serde_json::json!({
            "base_tree": &base_tree,
            "tree": entries,
        });
        let tree_url = repo_endpoint(repo, &["git", "trees"])?;
        let tree: RawSha = self
            .request_json(Method::POST, &tree_url, Some(&tree_body))
            .await?;

        // Read the branch again immediately before committing. If somebody
        // merged in the meantime, recreating the commit from the old base
        // would silently drop their work.
        let current_ref: RawRef = self.get_json(&base_url).await?;
        if current_ref.object.sha != base {
            return Err(GithubError::BranchMoved {
                branch: default_branch.to_owned(),
            });
        }

        let commit_body = serde_json::json!({
            "message": &changeset.commit_title,
            "tree": &tree.sha,
            "parents": [&base],
        });
        let commit_url = repo_endpoint(repo, &["git", "commits"])?;
        let commit: RawSha = self
            .request_json(Method::POST, &commit_url, Some(&commit_body))
            .await?;

        let branch = format!("vendor/{}", changeset.component);
        self.ensure_branch(repo, &branch, &commit.sha, default_branch)
            .await?;

        let pulls = self.open_pulls(repo).await?;
        if let Some(existing) = bot_pull(&pulls, repo, &branch, default_branch) {
            let number = existing.number.to_string();
            let url = repo_endpoint(repo, &["pulls", number.as_str()])?;
            let body = serde_json::json!({
                "title": &changeset.pr_title,
                "body": &changeset.pr_body,
            });
            let updated: RawPull = self.request_json(Method::PATCH, &url, Some(&body)).await?;
            return updated.into_outcome(branch, false);
        }

        let url = repo_endpoint(repo, &["pulls"])?;
        let body = serde_json::json!({
            "title": &changeset.pr_title,
            "head": &branch,
            "base": default_branch,
            "body": &changeset.pr_body,
        });
        let created: RawPull = self.request_json(Method::POST, &url, Some(&body)).await?;
        created.into_outcome(branch, true)
    }

    /// Uploads one file body and returns its blob SHA.
    async fn create_blob(&self, repo: &str, content_base64: &str) -> Result<String> {
        let url = repo_endpoint(repo, &["git", "blobs"])?;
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
    async fn ensure_branch(
        &self,
        repo: &str,
        branch: &str,
        commit: &str,
        default_branch: &str,
    ) -> Result<()> {
        let url = repo_endpoint(repo, &["git", "refs"])?;
        let body = serde_json::json!({
            "ref": format!("refs/heads/{branch}"),
            "sha": commit,
        });
        match self
            .request_json::<RawRef>(Method::POST, &url, Some(&body))
            .await
        {
            Ok(_) => Ok(()),
            Err(GithubError::Http { status: 422, .. }) => {
                let pulls = self.open_pulls(repo).await?;
                if bot_pull(&pulls, repo, branch, default_branch).is_none() {
                    return Err(GithubError::BranchExists {
                        branch: branch.to_owned(),
                    });
                }
                let url = git_ref_endpoint(repo, &["git", "refs", "heads"], branch)?;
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

fn bot_pull<'a>(
    pulls: &'a [PullInfo],
    repo: &str,
    branch: &str,
    default_branch: &str,
) -> Option<&'a PullInfo> {
    pulls.iter().find(|pull| {
        pull.head == branch
            && pull.head_repo.as_deref() == Some(repo)
            && pull.base_ref == default_branch
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accepts_bot_pulls_from_the_target_repository() {
        let target = PullInfo {
            number: 1,
            head: "vendor/demo".to_owned(),
            head_repo: Some("mkroman/k8s".to_owned()),
            base_ref: "main".to_owned(),
            title: "demo: Update to v1.0.0".to_owned(),
            draft: false,
            mergeable: None,
            merge_state_status: None,
        };
        let fork = PullInfo {
            number: 2,
            head: "vendor/demo".to_owned(),
            head_repo: Some("attacker/fork".to_owned()),
            base_ref: "main".to_owned(),
            title: "demo: Update to v1.0.0".to_owned(),
            draft: false,
            mergeable: None,
            merge_state_status: None,
        };
        let wrong_base = PullInfo {
            number: 3,
            head: "vendor/demo".to_owned(),
            head_repo: Some("mkroman/k8s".to_owned()),
            base_ref: "release".to_owned(),
            title: "demo: Update to v1.0.0".to_owned(),
            draft: false,
            mergeable: None,
            merge_state_status: None,
        };
        let pulls = vec![fork, wrong_base, target];
        let found = bot_pull(&pulls, "mkroman/k8s", "vendor/demo", "main").expect("target pull");
        assert_eq!(found.number, 1);
        assert!(bot_pull(&pulls, "mkroman/k8s", "vendor/other", "main").is_none());
    }

    #[test]
    fn shapes_tree_entries_for_writes_and_deletes()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let write = FileChange::Write {
            path: "vendor/manifests/demo.yaml".to_owned(),
            sha256: "ignored".to_owned(),
            size: 1,
            content_base64: "AA==".to_owned(),
        };
        let value = serde_json::to_value(tree_entry(&write, Some("blob-sha")))?;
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
        let value = serde_json::to_value(tree_entry(&delete, Some("ignored")))?;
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
