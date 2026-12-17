//! Data returned by the GitHub client and consumed by the planner.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// A GitHub release, reduced to the fields `revendor` needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    /// Release tag, for example `v3.6.4`.
    pub tag: String,
    /// Whether the release is a draft.
    pub draft: bool,
    /// Whether the release is marked as a pre-release.
    pub prerelease: bool,
    /// When the release was published.
    pub published_at: Option<Timestamp>,
    /// Release assets.
    pub assets: Vec<AssetInfo>,
    /// Release notes body, when the release has one.
    pub body: Option<String>,
}

/// A release asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetInfo {
    /// Asset file name.
    pub name: String,
    /// Immutable asset id used for downloads.
    pub id: u64,
    /// GitHub-computed digest, for example `sha256:...`.
    pub digest: Option<String>,
    /// Asset size in bytes.
    pub size: u64,
    /// When the asset was uploaded.
    pub created_at: Option<Timestamp>,
}

/// The commit a tag resolves to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitInfo {
    /// Full commit SHA.
    pub sha: String,
    /// Whether GitHub reports the commit signature as verified.
    pub verified: bool,
    /// Commit timestamp.
    pub committed_at: Timestamp,
}

/// Release notes for one version, rendered into an update pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseNote {
    /// Version without the tag prefix.
    pub version: String,
    /// Upstream tag.
    pub tag: String,
    /// Link to the release notes.
    pub url: String,
    /// Release notes body, sanitized and truncated when rendered.
    pub body: Option<String>,
}

/// An open pull request, reduced to the fields the planner needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullInfo {
    /// Pull request number.
    pub number: u64,
    /// Source branch name.
    pub head: String,
    /// Full name of the repository the head branch lives in, when GitHub reports it.
    pub head_repo: Option<String>,
    /// Base branch name.
    pub base_ref: String,
    /// Pull request title.
    pub title: String,
    /// Pull request body, when GitHub returned one.
    pub body: Option<String>,
    /// Whether the pull request is a draft.
    pub draft: bool,
    /// Whether GitHub reports the pull request as mergeable.
    pub mergeable: Option<bool>,
    /// GitHub's merge-state classification, for example `dirty` or `clean`.
    pub merge_state_status: Option<String>,
}
