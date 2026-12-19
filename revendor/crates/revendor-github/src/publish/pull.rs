//! Pull request response handling and matching for published change sets.

use revendor_core::PullInfo;
use serde::Deserialize;

use crate::error::{GithubError, Result};

use super::PublishOutcome;

/// A pull request as returned after creating or updating it.
#[derive(Debug, Deserialize)]
pub(super) struct RawPull {
    number: u64,
    html_url: Option<String>,
}

impl RawPull {
    pub(super) fn into_outcome(self, branch: String, created: bool) -> Result<PublishOutcome> {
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

/// Finds the bot's open pull request for `branch` targeting `default_branch`.
#[must_use]
pub(super) fn bot_pull<'a>(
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
    use revendor_core::PullInfo;

    #[test]
    fn only_accepts_bot_pulls_from_the_target_repository() {
        let target = PullInfo {
            number: 1,
            head: "vendor/demo".to_owned(),
            head_repo: Some("mkroman/k8s".to_owned()),
            base_ref: "main".to_owned(),
            title: "demo: Update to v1.0.0".to_owned(),
            body: None,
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
            body: None,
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
            body: None,
            draft: false,
            mergeable: None,
            merge_state_status: None,
        };
        let pulls = vec![fork, wrong_base, target];
        let found =
            super::bot_pull(&pulls, "mkroman/k8s", "vendor/demo", "main").expect("target pull");
        assert_eq!(found.number, 1);
        assert!(
            super::bot_pull(&pulls, "mkroman/k8s", "vendor/other", "main").is_none(),
            "another branch must not match"
        );
    }
}
