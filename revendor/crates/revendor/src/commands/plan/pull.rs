//! GitHub pull-request policy for planning one update.

use miette::Result;
use revendor_core::PullInfo;

use crate::context::Context;

/// Finds an open human pull request for `name` against the update repository.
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

/// Returns whether `pull` is the bot pull request for `title` on `branch`.
fn matches_bot_pull(
    pull: &PullInfo,
    branch: &str,
    target: &str,
    default_branch: &str,
    title: &str,
) -> bool {
    pull.head == branch && same_repository(pull, target, default_branch) && pull.title == title
}

/// Returns whether `pull` targets `target` from `default_branch`.
fn same_repository(pull: &PullInfo, target: &str, default_branch: &str) -> bool {
    pull.head_repo.as_deref() == Some(target) && pull.base_ref == default_branch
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
    name: &str,
    target: &str,
    pulls: &[PullInfo],
    default_branch: &str,
    title: &str,
    refresh: bool,
) -> Result<bool> {
    use miette::IntoDiagnostic as _;

    let branch = format!("vendor/{name}");
    let Some(candidate) = pulls
        .iter()
        .find(|pull| matches_bot_pull(pull, &branch, target, default_branch, title))
    else {
        return Ok(false);
    };
    let pull = if candidate.mergeable.is_none() {
        context
            .client
            .pull(target, candidate.number)
            .await
            .into_diagnostic()?
    } else {
        candidate.clone()
    };
    if !matches_bot_pull(&pull, &branch, target, default_branch, title) {
        println!("skip: {name} pull request changed while planning");
        return Ok(true);
    }
    if pull.mergeable.is_none() && pull.merge_state_status.is_none() {
        println!("skip: {name} mergeability is not computed yet; leaving it for the next run");
        return Ok(true);
    }
    if !needs_refresh(&pull, refresh) {
        println!("skip: {name} already has an open update pull request for {title}");
        return Ok(true);
    }
    println!(
        "refreshing {name}: regenerating pull request #{} from {default_branch}",
        pull.number
    );
    Ok(false)
}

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
    fn matches_bot_pull_by_branch_repository_base_and_title() {
        let bot = pull(Some(true), Some("clean"));
        assert!(
            super::matches_bot_pull(
                &bot,
                "vendor/demo",
                "mkroman/k8s",
                "main",
                "demo: Update to v1.0.0"
            ),
            "a pull request with the expected branch, repository, base and title should match"
        );
        assert!(
            !super::matches_bot_pull(
                &bot,
                "vendor/other",
                "mkroman/k8s",
                "main",
                "demo: Update to v1.0.0"
            ),
            "another branch must not match"
        );
        assert!(
            !super::matches_bot_pull(
                &bot,
                "vendor/demo",
                "other/k8s",
                "main",
                "demo: Update to v1.0.0"
            ),
            "another repository must not match"
        );
        assert!(
            !super::matches_bot_pull(
                &bot,
                "vendor/demo",
                "mkroman/k8s",
                "release",
                "demo: Update to v1.0.0"
            ),
            "another base branch must not match"
        );
        assert!(
            !super::matches_bot_pull(
                &bot,
                "vendor/demo",
                "mkroman/k8s",
                "main",
                "demo: Update to v2.0.0"
            ),
            "another title must not match"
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
