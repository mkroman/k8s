//! Planning orchestration and upstream preflight checks.

use std::path::Path;

use jiff::Timestamp;
use miette::Result;
use revendor_core::catalog::{Component, Preflight};
use revendor_core::changeset::ChangeSet;
use revendor_core::lock::Lock;
use revendor_core::template;
use semver::Version;

use super::build;
use super::fetch::{self, Fetched};
use super::notes;
use super::pull;
use super::request::PlanRequest;
use super::target;
use crate::commands::changeset;
use crate::commands::summary;
use crate::context::Context;

/// Builds a change set and prints or writes it.
pub(in crate::commands) async fn run(
    context: &Context,
    request: &PlanRequest<'_>,
    changeset_path: Option<&Path>,
    json: bool,
) -> Result<i32> {
    use miette::IntoDiagnostic as _;

    let Some(built) = plan(context, request).await? else {
        return Ok(2);
    };
    match changeset_path {
        Some(path) => {
            changeset::write_json(path, &built)?;
            summary::print_summary(&built);
        }
        None if json => {
            println!(
                "{}",
                serde_json::to_string_pretty(&built).into_diagnostic()?
            );
        }
        None => {
            summary::print_summary(&built);
            println!("\n{}", built.pr_body);
        }
    }
    Ok(0)
}

pub(in crate::commands) async fn plan(
    context: &Context,
    request: &PlanRequest<'_>,
) -> Result<Option<ChangeSet>> {
    use miette::IntoDiagnostic as _;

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
        && let Some(pull) = pull::find_human_pull(&pulls, name, target, default_branch)
    {
        println!(
            "skip: {name} already has an open pull request #{} ({})",
            pull.number, pull.head
        );
        return Ok(None);
    }
    let lock = context.lock(name)?;
    let Some((version, tag)) =
        target::resolve_target(context, component, request, Timestamp::now()).await?
    else {
        return Ok(None);
    };
    let title = component.title_for(&version.to_string());
    if let Some(target) = target
        && pull::skip_existing_pull(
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
                .parse::<Version>()
                .map_err(|error| miette::miette!("{}: {error}", component.name))
        })
        .transpose()?;
    let collected = notes::release_notes(context, component, current.as_ref(), &version).await;
    let fetched = fetch_upstream(context, component, &version, &tag, lock.as_ref()).await?;
    let changeset = build::build_changeset(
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
    version: &Version,
    tag: &str,
    lock: Option<&Lock>,
) -> Result<Fetched> {
    use miette::IntoDiagnostic as _;

    let name = component.name.as_str();
    let fetched = fetch::fetch_cached(context, component, version, tag).await?;
    if let Some(Preflight::QuayTag {
        repository,
        tag: template,
    }) = &component.preflight
    {
        let current = lock.map_or_else(|| version.to_string(), |lock| lock.version.clone());
        let tag = template::render(template, &current, &version.to_string());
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
