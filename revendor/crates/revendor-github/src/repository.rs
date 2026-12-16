//! Commit resolution and Git blob reads from the repository APIs.

use base64::Engine as _;
use jiff::Timestamp;
use revendor_core::{CommitInfo, RepositoryId};
use serde::Deserialize;

use crate::client::Client;
use crate::error::{GithubError, Result};
use crate::http::{repo_endpoint, with_query};
use crate::source::repository_id;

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

impl Client {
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
}

/// Decodes the base64 body of a Git blob, ignoring line breaks.
fn decode_blob(content: &str) -> std::result::Result<Vec<u8>, base64::DecodeError> {
    let compact: String = content
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD.decode(compact)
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
}
