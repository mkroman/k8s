//! Planning orchestration and upstream preflight checks.

use std::collections::BTreeSet;
use std::path::Path;

use jiff::Timestamp;
use miette::Result;
use revendor_core::PullInfo;
use revendor_core::catalog::{Component, Preflight};
use revendor_core::changeset::{ChangeSet, Unit, UnitKind, UpdateSpec, target_marker};
use revendor_core::lock::Lock;
use revendor_core::template;
use semver::Version;

use super::build;
use super::fetch::{self, Fetched};
use super::notes::{self, CollectedReleaseNotes};
use super::pull::{self, PullCheck};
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
    let (unit, members) = resolve_unit(context, name)?;
    let target = context.catalog.settings.publish_repository.as_deref();
    let default_branch = context.catalog.settings.default_branch.as_str();
    let pulls = match target {
        Some(repo) => context.client.open_pulls(repo).await.into_diagnostic()?,
        None => Vec::new(),
    };
    let base = context.base()?;

    let candidates = collect_candidates(context, request, &unit, &members, &pulls).await?;
    if candidates.is_empty() {
        println!("skip: {name} has no eligible updates");
        return Ok(None);
    }
    let title = planned_title(&unit, &candidates);
    let versions: Vec<(String, String)> = candidates
        .iter()
        .map(|candidate| {
            (
                candidate.component.name.clone(),
                candidate.version.to_string(),
            )
        })
        .collect();
    let marker = target_marker(
        &unit,
        versions
            .iter()
            .map(|(component, version)| (component.as_str(), version.as_str())),
    );
    if let Some(target) = target
        && pull::skip_existing_pull(
            context,
            &pulls,
            &PullCheck {
                name: &unit.name,
                branch: &unit.branch(),
                target,
                default_branch,
                title: &title,
                marker: &marker,
                refresh: request.refresh,
            },
        )
        .await?
    {
        return Ok(None);
    }

    let selected = fetch_selected(context, candidates).await?;
    let specs: Vec<UpdateSpec<'_>> = selected
        .iter()
        .map(|item| UpdateSpec {
            component: item.component,
            previous: item.lock.as_ref(),
            upstream: item.fetched.upstream(&item.collected),
        })
        .collect();
    let changeset = build::build_unit_changeset(
        context,
        unit,
        &specs,
        &base,
        request.policy.allow_crd_removal,
    )?;
    Ok(Some(changeset))
}

async fn collect_candidates<'component>(
    context: &Context,
    request: &PlanRequest<'_>,
    unit: &Unit,
    members: &[&'component Component],
    pulls: &[PullInfo],
) -> Result<Vec<Candidate<'component>>> {
    let grouped = unit.kind == UnitKind::Group;
    let target = context.catalog.settings.publish_repository.as_deref();
    let default_branch = context.catalog.settings.default_branch.as_str();
    let mut candidates = Vec::new();
    for component in members {
        if !request.ignore_in_flight
            && let Some(target) = target
            && let Some(pull) =
                pull::find_human_pull(pulls, &component.name, target, default_branch)
        {
            println!(
                "skip: {} already has an open pull request #{} ({})",
                component.name, pull.number, pull.head
            );
            if !grouped {
                return Ok(Vec::new());
            }
            continue;
        }
        let lock = context.lock(&component.name)?;
        let Some((version, tag)) =
            target::resolve_target(context, component, request, Timestamp::now()).await?
        else {
            if !grouped {
                return Ok(Vec::new());
            }
            continue;
        };
        candidates.push(Candidate {
            component,
            lock,
            version,
            tag,
        });
    }
    Ok(candidates)
}

async fn fetch_selected<'component>(
    context: &Context,
    candidates: Vec<Candidate<'component>>,
) -> Result<Vec<Selected<'component>>> {
    let mut selected = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let current = candidate
            .lock
            .as_ref()
            .map(|lock| {
                lock.version
                    .parse::<Version>()
                    .map_err(|error| miette::miette!("{}: {error}", candidate.component.name))
            })
            .transpose()?;
        let collected = notes::release_notes(
            context,
            candidate.component,
            current.as_ref(),
            &candidate.version,
        )
        .await;
        let fetched = fetch_upstream(
            context,
            candidate.component,
            &candidate.version,
            &candidate.tag,
            candidate.lock.as_ref(),
        )
        .await?;
        selected.push(Selected {
            component: candidate.component,
            lock: candidate.lock,
            collected,
            fetched,
        });
    }
    Ok(selected)
}

struct Candidate<'component> {
    component: &'component Component,
    lock: Option<Lock>,
    version: Version,
    tag: String,
}

struct Selected<'component> {
    component: &'component Component,
    lock: Option<Lock>,
    collected: CollectedReleaseNotes,
    fetched: Fetched,
}

fn resolve_unit<'context>(
    context: &'context Context,
    name: &str,
) -> Result<(Unit, Vec<&'context Component>)> {
    if let Some(group) = context.catalog.group(name) {
        let members = group
            .components
            .iter()
            .map(|component| context.component(component))
            .collect::<Result<Vec<_>>>()?;
        return Ok((Unit::group(&group.name), members));
    }
    let component = context.component(name)?;
    if let Some(group) = context.catalog.group_for_component(name) {
        let members = group
            .components
            .iter()
            .map(|component| context.component(component))
            .collect::<Result<Vec<_>>>()?;
        return Ok((Unit::group(&group.name), members));
    }
    Ok((Unit::component(name), vec![component]))
}

fn planned_title(unit: &Unit, candidates: &[Candidate<'_>]) -> String {
    if unit.kind == UnitKind::Component
        && let Some(candidate) = candidates.first()
    {
        return candidate
            .component
            .title_for(&candidate.version.to_string());
    }
    let tags: BTreeSet<&str> = candidates
        .iter()
        .map(|candidate| candidate.tag.as_str())
        .collect();
    if tags.len() == 1
        && let Some(tag) = tags.first()
    {
        format!("{}: Update to {tag}", unit.name)
    } else {
        format!("{}: Update dependencies", unit.name)
    }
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
        tag: template_text,
    }) = &component.preflight
    {
        let current = lock.map_or_else(|| version.to_string(), |lock| lock.version.clone());
        let tag = template::render(template_text, &current, &version.to_string());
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
