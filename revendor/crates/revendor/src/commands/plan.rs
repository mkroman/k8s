//! Shared planning helpers for `plan`, `outdated`, `update`, `adopt` and `verify`.

use std::path::Path;

use jiff::Timestamp;
use miette::IntoDiagnostic as _;
use revendor_core::catalog::Preflight;
use revendor_core::changeset::{self, BuildOptions, ChangeSet, Upstream};
use revendor_core::template::render;

use super::changeset::write_json;
use super::summary::print_summary;
use crate::context::Context;

mod evaluate;
mod fetch;
mod notes;

pub(super) use evaluate::{EvaluationStatus, evaluate};
pub(super) use fetch::fetch;
pub(super) use notes::release_notes;

/// Policy switches that bound which releases may be selected.
#[derive(Clone, Copy)]
pub(super) struct PlanPolicy {
    /// Allow breaking version bumps.
    pub(super) allow_major: bool,
    /// Allow a release that removes CRDs.
    pub(super) allow_crd_removal: bool,
}

/// Inputs for one plan.
pub(super) struct PlanRequest<'a> {
    /// Component name.
    pub(super) component: &'a str,
    /// Target version, when it was given explicitly.
    pub(super) to: Option<&'a str>,
    /// Select the newest allowed release.
    pub(super) latest: bool,
    /// Release-selection policy.
    pub(super) policy: PlanPolicy,
    /// Ignore an open human pull request for this component.
    pub(super) ignore_in_flight: bool,
    /// Force a fresh change set even if the bot pull request is mergeable.
    pub(super) refresh: bool,
}

/// Builds a change set and prints or writes it.
pub(super) async fn run(
    context: &Context,
    request: &PlanRequest<'_>,
    changeset: Option<&Path>,
    json: bool,
) -> miette::Result<i32> {
    let Some(built) = plan(context, request).await? else {
        return Ok(2);
    };
    match changeset {
        Some(path) => {
            write_json(path, &built)?;
            print_summary(&built);
        }
        None if json => {
            println!(
                "{}",
                serde_json::to_string_pretty(&built).into_diagnostic()?
            );
        }
        None => {
            print_summary(&built);
            println!("\n{}", built.pr_body);
        }
    }
    Ok(0)
}

pub(super) async fn plan(
    context: &Context,
    request: &PlanRequest<'_>,
) -> miette::Result<Option<ChangeSet>> {
    let PlanRequest {
        component: name,
        to,
        latest,
        policy,
        ignore_in_flight,
        refresh,
    } = *request;
    if to.is_none() && !latest {
        return Err(miette::miette!("pass --to <version> or --latest"));
    }
    let component = context.component(name)?;
    let target = context.catalog.settings.publish_repository.as_deref();
    let default_branch = context.catalog.settings.default_branch.as_str();
    let pulls = match target {
        Some(repo) => context.client.open_pulls(repo).await.into_diagnostic()?,
        None => Vec::new(),
    };
    let base = context.base()?;
    if !ignore_in_flight && let Some(target) = target {
        let prefix = format!("{name}/");
        if let Some(pull) = pulls.iter().find(|pull| {
            pull.head.starts_with(&prefix)
                && pull.head_repo.as_deref() == Some(target)
                && pull.base_ref == default_branch
        }) {
            println!(
                "skip: {name} already has an open pull request #{} ({})",
                pull.number, pull.head
            );
            return Ok(None);
        }
    }
    let lock = context.lock(name)?;
    let now = Timestamp::now();
    let (version, tag) = if let Some(text) = to {
        let version: semver::Version = text
            .parse()
            .map_err(|error| miette::miette!("{text:?} is not a version: {error}"))?;
        (version, format!("{}{text}", component.tag_prefix))
    } else {
        let evaluation = evaluate(context, component, policy.allow_major, now).await?;
        match evaluation.status {
            EvaluationStatus::Update | EvaluationStatus::Unlocked => {
                let Some(candidate) = evaluation.allowed.or(evaluation.latest) else {
                    println!("skip: {name} has no releases");
                    return Ok(None);
                };
                (candidate.version, candidate.tag)
            }
            EvaluationStatus::Current => {
                println!("skip: {name} is up to date");
                return Ok(None);
            }
            EvaluationStatus::NotReady(reason) => {
                println!("skip: {name} is not ready ({reason})");
                return Ok(None);
            }
            EvaluationStatus::Refused => {
                println!("skip: {name} has no non-breaking update");
                return Ok(None);
            }
            EvaluationStatus::Held => {
                println!("skip: {name} is held in its lock");
                return Ok(None);
            }
        }
    };
    let title = component.title_for(&version.to_string());
    if let Some(target) = target {
        let branch = format!("vendor/{name}");
        if let Some(candidate) = pulls.iter().find(|pull| {
            pull.head == branch
                && pull.head_repo.as_deref() == Some(target)
                && pull.base_ref == default_branch
                && pull.title == title
        }) {
            let pull = if candidate.mergeable.is_none() {
                context
                    .client
                    .pull(target, candidate.number)
                    .await
                    .into_diagnostic()?
            } else {
                candidate.clone()
            };
            let still_matches = pull.head == branch
                && pull.head_repo.as_deref() == Some(target)
                && pull.base_ref == default_branch
                && pull.title == title;
            if !still_matches {
                println!("skip: {name} pull request changed while planning");
                return Ok(None);
            }
            if pull.mergeable.is_none() && pull.merge_state_status.is_none() {
                println!(
                    "skip: {name} mergeability is not computed yet; leaving it for the next run"
                );
                return Ok(None);
            }
            if !needs_refresh(&pull, refresh) {
                println!("skip: {name} already has an open update pull request for {title}");
                return Ok(None);
            }
            println!(
                "refreshing {name}: regenerating pull request #{} from {default_branch}",
                pull.number
            );
        }
    }
    let current = lock
        .as_ref()
        .map(|lock| {
            lock.version
                .parse::<semver::Version>()
                .map_err(|error| miette::miette!("{}: {error}", component.name))
        })
        .transpose()?;
    let notes = release_notes(context, component, current.as_ref(), &version).await;
    let fetched = fetch(context, component, &version, &tag).await?;
    if let Some(Preflight::QuayTag {
        repository,
        tag: template,
    }) = &component.preflight
    {
        let current = lock
            .as_ref()
            .map_or_else(|| version.to_string(), |lock| lock.version.clone());
        let tag = render(template, &current, &version.to_string());
        if !context
            .client
            .quay_tag_exists(repository, &tag)
            .await
            .into_diagnostic()?
        {
            return Err(miette::miette!(
                "quay tag {repository}:{tag} does not exist; refusing to update {name}"
            ));
        }
    }
    let upstream = Upstream {
        version: &fetched.version,
        tag: &fetched.tag,
        commit: &fetched.commit,
        digest: fetched.digest.clone(),
        digest_kind: fetched.digest_kind,
        source_ref: fetched.source_ref.clone(),
        bytes: &fetched.bytes,
        release_url: fetched.release_url.clone(),
        notes: &notes,
    };
    let changeset = changeset::build(
        &context.root,
        component,
        lock.as_ref(),
        &upstream,
        &BuildOptions {
            tool_version: env!("CARGO_PKG_VERSION"),
            lock_dir: &context.catalog.settings.lock_dir,
            base: &base,
            allow_crd_removal: policy.allow_crd_removal,
        },
    )
    .into_diagnostic()?;
    Ok(Some(changeset))
}

fn needs_refresh(pull: &revendor_core::PullInfo, force: bool) -> bool {
    force || pull.merge_state_status.as_deref() == Some("dirty")
}

#[cfg(test)]
mod tests {
    use super::needs_refresh;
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

    #[test]
    fn refreshes_conflicting_or_forced_pulls() {
        assert!(!needs_refresh(&pull(Some(true), Some("clean")), false));
        assert!(needs_refresh(&pull(Some(false), Some("dirty")), false));
        assert!(needs_refresh(&pull(Some(true), Some("dirty")), false));
        assert!(needs_refresh(&pull(Some(true), Some("clean")), true));
        assert!(!needs_refresh(&pull(None, None), false));
        assert!(!needs_refresh(&pull(Some(true), Some("blocked")), false));
        assert!(!needs_refresh(&pull(Some(true), Some("behind")), false));
        assert!(!needs_refresh(&pull(Some(true), Some("unstable")), false));
    }
}
