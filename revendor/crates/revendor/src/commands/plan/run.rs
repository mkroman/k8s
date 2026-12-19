//! Planning orchestration and upstream preflight checks.

use std::collections::BTreeSet;
use std::path::Path;

use jiff::Timestamp;
use miette::Result;
use revendor_core::PullInfo;
use revendor_core::catalog::{Component, Preflight};
use revendor_core::changeset as core_changeset;
use revendor_core::changeset::{ChangeSet, Unit, UnitKind, UpdateSpec};
use revendor_core::lock::Lock;
use revendor_core::template;
use semver::Version;

use super::build;
use super::fetch::{self, Fetched};
use super::notes::{self, CollectedReleaseNotes};
use super::pull::{self, PullCheck};
use super::request::PlanRequest;
use super::target::{self, Target};
use crate::commands::changeset;
use crate::commands::summary;
use crate::context::Context;

/// Builds a change set and prints or writes it.
///
/// # Errors
///
/// Returns an error when planning, writing the change set or serializing JSON
/// fails.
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

/// Plans one component or group update.
///
/// # Errors
///
/// Returns an error when the request is invalid or selection, fetching or
/// change-set staging fails.
pub(in crate::commands) async fn plan(
    context: &Context,
    request: &PlanRequest<'_>,
) -> Result<Option<ChangeSet>> {
    use miette::IntoDiagnostic as _;

    let name = request.component;
    if request.to.is_none() && !request.latest {
        return Err(miette::miette!("pass --to <version> or --latest"));
    }
    let ResolvedUnit { unit, members } = resolve_unit(context, name)?;
    let publish_repository = context.catalog.settings.publish_repository.as_deref();
    let default_branch = context.catalog.settings.default_branch.as_str();
    let pulls = match publish_repository {
        Some(repository) => context
            .client
            .open_pulls(repository)
            .await
            .into_diagnostic()?,
        None => Vec::new(),
    };
    let base = context.base()?;

    let candidates = collect_candidates(context, request, &unit, &members, &pulls).await?;
    if candidates.is_empty() {
        println!("skip: {name} has no eligible updates");
        return Ok(None);
    }
    let title = planned_title(&unit, &candidates);
    let versions: Vec<(&str, String)> = candidates
        .iter()
        .map(|candidate| {
            (
                candidate.component.name.as_str(),
                candidate.version.to_string(),
            )
        })
        .collect();
    let marker = core_changeset::target_marker(
        &unit,
        versions
            .iter()
            .map(|(component, version)| (*component, version.as_str())),
    );
    if let Some(repository) = publish_repository
        && pull::skip_existing_pull(
            context,
            &pulls,
            &PullCheck {
                name: &unit.name,
                branch: &unit.branch(),
                target: repository,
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
    let publish_repository = context.catalog.settings.publish_repository.as_deref();
    let default_branch = context.catalog.settings.default_branch.as_str();
    let mut candidates: Vec<Candidate<'component>> = Vec::new();
    for &component in members {
        if !request.ignore_in_flight
            && let Some(repository) = publish_repository
            && let Some(pull) =
                pull::find_human_pull(pulls, &component.name, repository, default_branch)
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
        let resolved = if grouped && let Some(text) = request.to {
            explicit_group_target(component, lock.as_ref(), text)?
        } else {
            target::resolve_target(context, component, request, Timestamp::now()).await?
        };
        let Some(target) = resolved else {
            if !grouped {
                return Ok(Vec::new());
            }
            continue;
        };
        candidates.push(Candidate {
            component,
            lock,
            version: target.version,
            tag: target.tag,
        });
    }
    Ok(candidates)
}

async fn fetch_selected<'component>(
    context: &Context,
    candidates: Vec<Candidate<'component>>,
) -> Result<Vec<Selected<'component>>> {
    let mut selected: Vec<Selected<'component>> = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let current: Option<Version> = candidate
            .lock
            .as_ref()
            .map(|lock| {
                lock.version
                    .parse()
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

/// A resolved component or group and the components that belong to it.
struct ResolvedUnit<'context> {
    unit: Unit,
    members: Vec<&'context Component>,
}

fn resolve_unit<'context>(
    context: &'context Context,
    name: &str,
) -> Result<ResolvedUnit<'context>> {
    if let Some(group) = context.catalog.group(name) {
        let members = group
            .components
            .iter()
            .map(|component| context.component(component))
            .collect::<Result<Vec<_>>>()?;
        return Ok(ResolvedUnit {
            unit: Unit::group(&group.name),
            members,
        });
    }
    let component = context.component(name)?;
    if let Some(group) = context.catalog.group_for_component(name) {
        let members = group
            .components
            .iter()
            .map(|component| context.component(component))
            .collect::<Result<Vec<_>>>()?;
        return Ok(ResolvedUnit {
            unit: Unit::group(&group.name),
            members,
        });
    }
    Ok(ResolvedUnit {
        unit: Unit::component(name),
        members: vec![component],
    })
}

#[must_use]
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

fn explicit_group_target(
    component: &Component,
    lock: Option<&Lock>,
    text: &str,
) -> Result<Option<Target>> {
    let name = component.name.as_str();
    if lock.is_some_and(|lock| lock.hold) {
        println!("skip: {name} is held in its lock");
        return Ok(None);
    }
    let target = target::explicit_target(component, text)?;
    if let Some(lock) = lock {
        let current: Version = lock
            .version
            .parse()
            .map_err(|error| miette::miette!("{name}: {error}"))?;
        if target.version <= current {
            println!("skip: {name} is already at or past {}", target.version);
            return Ok(None);
        }
    }
    Ok(Some(target))
}

/// Fetches the upstream artifact and validates its preflight requirement.
///
/// # Errors
///
/// Returns an error when fetching fails or the required preflight tag does not
/// exist.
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
        let version_text = version.to_string();
        let current = lock.map_or(version_text.as_str(), |lock| lock.version.as_str());
        let tag = template::render(template_text, current, &version_text);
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

#[cfg(test)]
mod tests {
    use revendor_core::catalog::{Breaking, Component, Source, SourcePlatform};
    use revendor_core::lock::{DigestKind, LOCK_FORMAT, Lock};

    fn component() -> Component {
        Component {
            name: "demo".to_owned(),
            description: None,
            repository: "example/demo".to_owned(),
            platform: SourcePlatform::GitHub,
            tag_prefix: "v".to_owned(),
            file: "demo-v{version}.yaml".to_owned(),
            references: Vec::new(),
            owned: Vec::new(),
            validate: Vec::new(),
            breaking: Breaking::default(),
            min_age: None,
            commit_template: "{name}: Update to v{version}".to_owned(),
            source: Source::ReleaseAsset {
                asset: "demo.yaml".to_owned(),
            },
            assertions: Vec::new(),
            edits: Vec::new(),
            preflight: None,
        }
    }

    fn lock(version: &str, hold: bool) -> Lock {
        Lock {
            format: LOCK_FORMAT,
            tool_version: "0.1.0".to_owned(),
            name: "demo".to_owned(),
            version: version.to_owned(),
            tag: format!("v{version}"),
            commit: "a".repeat(40),
            verified: true,
            digest: format!("sha256:{}", "b".repeat(64)),
            digest_kind: DigestKind::Asset,
            source_ref: "release-asset:1".to_owned(),
            file: format!("demo-v{version}.yaml"),
            size: 1,
            hold,
        }
    }

    #[test]
    fn explicit_group_target_skips_held_members() {
        let component = component();
        let result = super::explicit_group_target(&component, Some(&lock("1.0.0", true)), "1.1.0")
            .expect("target resolution");
        assert!(result.is_none(), "held members must be omitted");
    }

    #[test]
    fn explicit_group_target_skips_current_or_newer_members() {
        let component = component();
        for version in ["1.1.0", "1.2.0"] {
            let result =
                super::explicit_group_target(&component, Some(&lock(version, false)), "1.1.0")
                    .expect("target resolution");
            assert!(
                result.is_none(),
                "member at {version} must not be moved to 1.1.0"
            );
        }
    }

    #[test]
    fn explicit_group_target_includes_older_and_unlocked_members() {
        let component = component();
        let older = super::explicit_group_target(&component, Some(&lock("1.0.0", false)), "1.1.0")
            .expect("target resolution")
            .expect("older member updated");
        assert_eq!(
            older.version.to_string(),
            "1.1.0",
            "older member should update to the requested target"
        );
        assert_eq!(
            older.tag, "v1.1.0",
            "tag should include the component tag prefix"
        );
        let unlocked = super::explicit_group_target(&component, None, "1.1.0")
            .expect("target resolution")
            .expect("unlocked member included");
        assert_eq!(
            unlocked.version.to_string(),
            "1.1.0",
            "unlocked member should update to the requested target"
        );
    }
}
