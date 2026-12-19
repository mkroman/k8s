//! GitHub pull-request policy for planning one update.

use miette::Result;
use revendor_core::PullInfo;

use crate::context::Context;

/// Finds an open human pull request for `name` against the update repository.
#[must_use]
pub(super) fn find_human_pull<'a>(
    pulls: &'a [PullInfo],
    name: &str,
    target: &str,
    default_branch: &str,
) -> Option<&'a PullInfo> {
    let prefix = format!("{name}/");
    pulls.iter().find(|pull| {
        pull.head.starts_with(&prefix) && same_repository(pull, target, default_branch)
    })
}

/// Returns whether `pull` is the bot pull request on `branch`.
#[must_use]
fn matches_bot_pull(pull: &PullInfo, branch: &str, target: &str, default_branch: &str) -> bool {
    pull.head == branch && same_repository(pull, target, default_branch)
}

/// Returns whether `pull` targets `target` from `default_branch`.
#[must_use]
fn same_repository(pull: &PullInfo, target: &str, default_branch: &str) -> bool {
    pull.head_repo.as_deref() == Some(target) && pull.base_ref == default_branch
}

/// Identifies the bot pull request a plan might update.
pub(super) struct PullCheck<'a> {
    /// Unit name shown in diagnostics.
    pub(super) name: &'a str,
    /// Branch owned by the unit.
    pub(super) branch: &'a str,
    /// Repository receiving the pull request.
    pub(super) target: &'a str,
    /// Base branch of the pull request.
    pub(super) default_branch: &'a str,
    /// Title the new or updated pull request would have.
    pub(super) title: &'a str,
    /// Hidden marker identifying the planned target versions.
    pub(super) marker: &'a str,
    /// Regenerate even a mergeable pull request.
    pub(super) refresh: bool,
}

/// Inspects an existing bot pull request and decides whether to skip planning.
///
/// When `refresh` is true, a mergeable bot pull request is regenerated instead
/// of skipped.
///
/// # Errors
///
/// Returns an error when fetching the pull request to compute mergeability fails.
pub(super) async fn skip_existing_pull(
    context: &Context,
    pulls: &[PullInfo],
    check: &PullCheck<'_>,
) -> Result<bool> {
    use miette::IntoDiagnostic as _;

    let name = check.name;
    let branch = check.branch;
    let target = check.target;
    let default_branch = check.default_branch;
    let title = check.title;
    let marker = check.marker;
    let refresh = check.refresh;
    let Some(candidate) = pulls
        .iter()
        .find(|pull| matches_bot_pull(pull, branch, target, default_branch))
    else {
        return Ok(false);
    };
    let refreshed = if candidate.mergeable.is_none() {
        Some(
            context
                .client
                .pull(target, candidate.number)
                .await
                .into_diagnostic()?,
        )
    } else {
        None
    };
    let pull = refreshed.as_ref().unwrap_or(candidate);
    if !matches_bot_pull(pull, branch, target, default_branch) {
        println!("skip: {name} pull request changed while planning");
        return Ok(true);
    }
    if pull.mergeable.is_none() && pull.merge_state_status.is_none() {
        println!("skip: {name} mergeability is not computed yet; leaving it for the next run");
        return Ok(true);
    }
    let same_target = carries_target(pull, marker);
    if !needs_refresh(pull, refresh) && same_target {
        println!("skip: {name} already has an open update pull request for {title}");
        return Ok(true);
    }
    if same_target {
        println!(
            "refreshing {name}: regenerating pull request #{} from {default_branch}",
            pull.number
        );
    } else {
        println!(
            "updating {name}: pull request #{} does not carry the planned versions",
            pull.number
        );
    }
    Ok(false)
}

#[must_use]
fn carries_target(pull: &PullInfo, marker: &str) -> bool {
    pull.body
        .as_deref()
        .is_some_and(|body| body.lines().any(|line| line == marker))
}

#[must_use]
fn needs_refresh(pull: &PullInfo, force: bool) -> bool {
    force || pull.merge_state_status.as_deref() == Some("dirty")
}

#[cfg(test)]
mod tests {
    use revendor_core::PullInfo;

    fn pull(mergeable: Option<bool>, state: Option<&str>) -> PullInfo {
        PullInfo {
            number: 1,
            head: "vendor/demo".to_owned(),
            head_repo: Some("mkroman/k8s".to_owned()),
            base_ref: "main".to_owned(),
            title: "demo: Update to v1.0.0".to_owned(),
            body: None,
            draft: false,
            mergeable,
            merge_state_status: state.map(ToOwned::to_owned),
        }
    }

    fn pull_with_head(head: &str, title: &str) -> PullInfo {
        PullInfo {
            number: 1,
            head: head.to_owned(),
            title: title.to_owned(),
            ..pull(Some(true), Some("clean"))
        }
    }

    #[test]
    fn refreshes_conflicting_or_forced_pulls() {
        assert!(
            !super::needs_refresh(&pull(Some(true), Some("clean")), false),
            "a clean mergeable pull request should not refresh"
        );
        assert!(
            super::needs_refresh(&pull(Some(false), Some("dirty")), false),
            "a conflicting pull request should refresh"
        );
        assert!(
            super::needs_refresh(&pull(Some(true), Some("dirty")), false),
            "a dirty merge state should refresh even when mergeable"
        );
        assert!(
            super::needs_refresh(&pull(Some(true), Some("clean")), true),
            "force should refresh a clean mergeable pull request"
        );
        assert!(
            !super::needs_refresh(&pull(None, None), false),
            "unknown mergeability should not refresh"
        );
        assert!(
            !super::needs_refresh(&pull(Some(true), Some("blocked")), false),
            "a blocked pull request should not refresh"
        );
        assert!(
            !super::needs_refresh(&pull(Some(true), Some("behind")), false),
            "a behind pull request should not refresh"
        );
        assert!(
            !super::needs_refresh(&pull(Some(true), Some("unstable")), false),
            "an unstable pull request should not refresh"
        );
    }

    #[test]
    fn matches_bot_pull_by_branch_repository_and_base() {
        let bot = pull(Some(true), Some("clean"));
        assert!(
            super::matches_bot_pull(&bot, "vendor/demo", "mkroman/k8s", "main"),
            "a pull request with the expected branch, repository and base should match"
        );
        assert!(
            !super::matches_bot_pull(&bot, "vendor/other", "mkroman/k8s", "main"),
            "another branch must not match"
        );
        assert!(
            !super::matches_bot_pull(&bot, "vendor/demo", "other/k8s", "main"),
            "another repository must not match"
        );
        assert!(
            !super::matches_bot_pull(&bot, "vendor/demo", "mkroman/k8s", "release"),
            "another base branch must not match"
        );
    }

    #[test]
    fn recognizes_a_pull_request_carrying_the_target_marker() {
        let marker = "<!-- revendor-target unit=group/demo updates=a=1.0.0,b=2.0.0 -->";
        let mut pull = pull(Some(true), Some("clean"));
        assert!(
            !super::carries_target(&pull, marker),
            "a pull request without a body must not carry a target marker"
        );
        pull.body = Some(format!("body\n{marker}\n"));
        assert!(
            super::carries_target(&pull, marker),
            "a pull request body containing the exact marker line should match"
        );
        assert!(
            !super::carries_target(&pull, "<!-- revendor-target other -->"),
            "a different marker must not match"
        );
    }

    #[test]
    fn finds_human_pull_only_for_component_prefix() {
        let human = pull_with_head("demo/fix", "demo: update");
        let pulls = vec![pull_with_head("demo2/fix", "demo2: update"), human];
        let found = super::find_human_pull(&pulls, "demo", "mkroman/k8s", "main");
        assert_eq!(found.map(|pull| pull.head.as_str()), Some("demo/fix"));
        assert!(
            super::find_human_pull(&pulls, "demo", "other/k8s", "main").is_none(),
            "a pull request targeting another repository must not match"
        );
        assert!(
            super::find_human_pull(&pulls, "demo", "mkroman/k8s", "release").is_none(),
            "a pull request targeting another base branch must not match"
        );
    }
}
