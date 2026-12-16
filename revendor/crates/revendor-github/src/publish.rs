//! Publishing change sets as branches and pull requests through the Git Data
//! API. No local git repository or `gh` binary is involved.
//!
//! The root owns [`PublishOutcome`] and the publish pipeline. Git Data API
//! wire types, tree shaping and branch helpers live in `git`; pull request
//! response handling and matching live in `pull`.

mod git;
mod pull;

use reqwest::Method;
use revendor_core::{ChangeSet, FileChange};
use serde::{Deserialize, Serialize};

use crate::client::Client;
use crate::error::{GithubError, Result};
use crate::http::{git_ref_endpoint, repo_endpoint};

use git::{RawCommit, RawRef, RawSha, tree_entry};
use pull::{RawPull, bot_pull};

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
}
