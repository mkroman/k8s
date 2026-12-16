//! Shared planning helpers for `plan`, `outdated`, `update`, `adopt` and `verify`.

use std::path::Path;

use jiff::Timestamp;
use miette::IntoDiagnostic as _;
use revendor_core::catalog::{Component, Preflight};
use revendor_core::changeset::ChangeSet;
use revendor_core::lock::Lock;
use revendor_core::template::render;

use super::changeset::write_json;
use super::summary::print_summary;
use crate::cli::PlanArgs;
use crate::context::Context;

mod build;
mod evaluate;
mod fetch;
mod notes;
mod pull;
mod target;

pub(super) use build::build_changeset;
pub(super) use evaluate::{EvaluationStatus, evaluate};
use fetch::Fetched;
pub(super) use fetch::{fetch, fetch_cached};
pub(super) use notes::release_notes;
use pull::{find_human_pull, skip_existing_pull};
pub(super) use target::explicit_target;
use target::resolve_target;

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

impl<'a> From<&'a PlanArgs> for PlanRequest<'a> {
    fn from(args: &'a PlanArgs) -> Self {
        Self {
            component: &args.component,
            to: args.to.as_deref(),
            latest: args.latest,
            policy: PlanPolicy {
                allow_major: args.allow_major,
                allow_crd_removal: args.allow_crd_removal,
            },
            ignore_in_flight: args.ignore_in_flight,
            refresh: args.refresh,
        }
    }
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
    let name = request.component;
    if request.to.is_none() && !request.latest {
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
    if !request.ignore_in_flight
        && let Some(target) = target
        && let Some(pull) = find_human_pull(&pulls, name, target, default_branch)
    {
        println!(
            "skip: {name} already has an open pull request #{} ({})",
            pull.number, pull.head
        );
        return Ok(None);
    }
    let lock = context.lock(name)?;
    let Some((version, tag)) =
        resolve_target(context, component, request, Timestamp::now()).await?
    else {
        return Ok(None);
    };
    let title = component.title_for(&version.to_string());
    if let Some(target) = target
        && skip_existing_pull(
            context,
            name,
            target,
            &pulls,
            default_branch,
            &title,
            request.refresh,
        )
        .await?
    {
        return Ok(None);
    }
    let current = lock
        .as_ref()
        .map(|lock| {
            lock.version
                .parse::<semver::Version>()
                .map_err(|error| miette::miette!("{}: {error}", component.name))
        })
        .transpose()?;
    let collected = release_notes(context, component, current.as_ref(), &version).await;
    let fetched = fetch_upstream(context, component, &version, &tag, lock.as_ref()).await?;
    let changeset = build_changeset(
        context,
        component,
        lock.as_ref(),
        &fetched,
        &collected,
        &base,
        request.policy.allow_crd_removal,
    )?;
    Ok(Some(changeset))
}

/// Fetches the upstream artifact and validates its preflight requirement.
async fn fetch_upstream(
    context: &Context,
    component: &Component,
    version: &semver::Version,
    tag: &str,
    lock: Option<&Lock>,
) -> miette::Result<Fetched> {
    let name = component.name.as_str();
    let fetched = fetch_cached(context, component, version, tag).await?;
    if let Some(Preflight::QuayTag {
        repository,
        tag: template,
    }) = &component.preflight
    {
        let current = lock.map_or_else(|| version.to_string(), |lock| lock.version.clone());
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
    Ok(fetched)
}
