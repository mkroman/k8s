//! Shared planning helpers for `plan`, `outdated`, `update`, `adopt` and `verify`.

use std::path::Path;

use jiff::Timestamp;
use miette::IntoDiagnostic as _;
use revendor_core::catalog::{Component, Preflight, Source};
use revendor_core::changeset::{self, BuildOptions, ChangeSet, Upstream};
use revendor_core::digest::{git_blob_sha1, sha256_hex};
use revendor_core::lock::DigestKind;
use revendor_core::model::{CommitInfo, ReleaseInfo, ReleaseNote};
use revendor_core::template::render;
use revendor_core::version::{self, Candidate};

use super::changeset::write_json;
use super::summary::print_summary;
use crate::context::Context;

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

/// One component's upstream position, as reported by `outdated`.
pub(super) struct Evaluation {
    /// Component name.
    pub(super) component: String,
    /// Currently locked version.
    pub(super) current: Option<semver::Version>,
    /// Newest released version.
    pub(super) latest: Option<Candidate>,
    /// Newest version allowed by the breaking-change policy.
    pub(super) allowed: Option<Candidate>,
    /// Classified status.
    pub(super) status: EvaluationStatus,
}

/// Classified upstream position for a component.
pub(super) enum EvaluationStatus {
    /// The locked version is the newest release.
    Current,
    /// A ready update exists.
    Update,
    /// The component has no lock.
    Unlocked,
    /// An update exists but is not ready yet.
    NotReady(String),
    /// No allowed update exists.
    Refused,
    /// The lock holds the component.
    Held,
}

impl EvaluationStatus {
    /// Stable label used in tables and JSON.
    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Update => "update",
            Self::Unlocked => "unlocked",
            Self::NotReady(_) => "not-ready",
            Self::Refused => "refused",
            Self::Held => "held",
        }
    }
}

pub(super) async fn evaluate(
    context: &Context,
    component: &Component,
    allow_major: bool,
    now: Timestamp,
) -> miette::Result<Evaluation> {
    let lock = context.lock(&component.name)?;
    let current = lock
        .as_ref()
        .map(|lock| {
            lock.version
                .parse::<semver::Version>()
                .map_err(|error| miette::miette!("{}: {error}", component.name))
        })
        .transpose()?;
    let releases = context
        .client
        .releases(
            &component.repository,
            context.catalog.settings.release_pages,
        )
        .await
        .into_diagnostic()?;
    let candidates = version::candidates(&releases, &component.tag_prefix, &component.repository);
    let latest = candidates.first().cloned();

    let Some(current) = current else {
        return Ok(Evaluation {
            component: component.name.clone(),
            current: None,
            latest,
            allowed: None,
            status: EvaluationStatus::Unlocked,
        });
    };
    if lock.as_ref().is_some_and(|lock| lock.hold) {
        return Ok(Evaluation {
            component: component.name.clone(),
            current: Some(current),
            latest,
            allowed: None,
            status: EvaluationStatus::Held,
        });
    }
    if latest
        .as_ref()
        .is_none_or(|candidate| candidate.version <= current)
    {
        return Ok(Evaluation {
            component: component.name.clone(),
            current: Some(current),
            latest,
            allowed: None,
            status: EvaluationStatus::Current,
        });
    }
    let allowed =
        version::latest_allowed(&candidates, &current, component.breaking, allow_major).cloned();
    let Some(allowed) = allowed else {
        return Ok(Evaluation {
            component: component.name.clone(),
            current: Some(current),
            latest,
            allowed: None,
            status: EvaluationStatus::Refused,
        });
    };
    let ready = readiness(context, component, &releases, &allowed, now).await?;
    let status = match ready {
        Ok(()) => EvaluationStatus::Update,
        Err(reason) => EvaluationStatus::NotReady(reason),
    };
    Ok(Evaluation {
        component: component.name.clone(),
        current: Some(current),
        latest,
        allowed: Some(allowed),
        status,
    })
}

async fn readiness(
    context: &Context,
    component: &Component,
    releases: &[ReleaseInfo],
    candidate: &Candidate,
    now: Timestamp,
) -> miette::Result<std::result::Result<(), String>> {
    let min_age = component
        .min_age_secs(&context.catalog.settings)
        .into_diagnostic()?;
    let ready_after =
        version::parse_duration(&context.catalog.settings.ready_after).into_diagnostic()?;
    let Some(release) = releases.iter().find(|release| release.tag == candidate.tag) else {
        return Ok(Err(format!(
            "release {} is no longer listed",
            candidate.tag
        )));
    };
    if min_age > 0 {
        let Some(published) = release.published_at else {
            return Ok(Err("release has no publication time".to_owned()));
        };
        if now.as_second() - published.as_second() < min_age {
            return Ok(Err(format!(
                "release is younger than the {min_age}s cooldown"
            )));
        }
    }
    match &component.source {
        Source::ReleaseAsset { asset } => {
            let asset = render(
                asset,
                &candidate.version.to_string(),
                &candidate.version.to_string(),
            );
            let Some(info) = release.assets.iter().find(|item| item.name == asset) else {
                return Ok(Err(format!("release {} has no {asset} yet", release.tag)));
            };
            if info.digest.is_none() {
                return Ok(Err(format!("{asset} has no digest yet")));
            }
            let Some(created) = info.created_at else {
                return Ok(Err(format!("{asset} has no upload time")));
            };
            if now.as_second() - created.as_second() < ready_after {
                return Ok(Err(format!(
                    "{asset} was uploaded less than {ready_after}s ago"
                )));
            }
        }
        Source::GitFile { .. } => {
            let commit = context
                .client
                .resolve_commit(&component.repository, &candidate.tag)
                .await
                .into_diagnostic()?;
            if now.as_second() - commit.committed_at.as_second() < ready_after {
                return Ok(Err(format!(
                    "{} was committed less than {ready_after}s ago",
                    candidate.tag
                )));
            }
        }
    }
    if let Some(Preflight::QuayTag { repository, tag }) = &component.preflight {
        let tag = render(
            tag,
            &candidate.version.to_string(),
            &candidate.version.to_string(),
        );
        if !context
            .client
            .quay_tag_exists(repository, &tag)
            .await
            .into_diagnostic()?
        {
            return Ok(Err(format!("quay tag {repository}:{tag} does not exist")));
        }
    }
    Ok(Ok(()))
}

/// The artifact fetched for one upstream release.
pub(super) struct Fetched {
    /// Target semantic version.
    pub(super) version: semver::Version,
    /// Upstream tag.
    pub(super) tag: String,
    /// Commit the tag resolved to.
    pub(super) commit: CommitInfo,
    /// Downloaded bytes.
    pub(super) bytes: Vec<u8>,
    /// Digest of the bytes.
    pub(super) digest: String,
    /// Where the digest came from.
    pub(super) digest_kind: DigestKind,
    /// Immutable upstream reference.
    pub(super) source_ref: String,
    /// Release URL.
    pub(super) release_url: Option<String>,
}

pub(super) async fn fetch(
    context: &Context,
    component: &Component,
    version: &semver::Version,
    tag: &str,
) -> miette::Result<Fetched> {
    let release_url = Some(format!(
        "https://github.com/{}/releases/tag/{tag}",
        component.repository
    ));
    match &component.source {
        Source::ReleaseAsset { asset } => {
            let release = context
                .client
                .release(&component.repository, tag)
                .await
                .into_diagnostic()?;
            let asset = render(asset, &version.to_string(), &version.to_string());
            let Some(info) = release.assets.iter().find(|item| item.name == asset) else {
                return Err(miette::miette!(
                    "release {tag} of {} has no asset {asset}",
                    component.repository
                ));
            };
            let bytes = context
                .client
                .download_asset(&component.repository, info.id, 64 * 1024 * 1024)
                .await
                .into_diagnostic()?;
            let digest = match &info.digest {
                Some(digest) => digest.clone(),
                None => format!("sha256:{}", sha256_hex(&bytes)),
            };
            let digest_kind = if info.digest.is_some() {
                DigestKind::Asset
            } else {
                DigestKind::Computed
            };
            let commit = context
                .client
                .resolve_commit(&component.repository, tag)
                .await
                .into_diagnostic()?;
            Ok(Fetched {
                version: version.clone(),
                tag: tag.to_owned(),
                commit,
                bytes,
                digest,
                digest_kind,
                source_ref: format!("release-asset:{}", info.id),
                release_url,
            })
        }
        Source::GitFile { path } => {
            let commit = context
                .client
                .resolve_commit(&component.repository, tag)
                .await
                .into_diagnostic()?;
            let blob_sha = context
                .client
                .file_blob_sha(&component.repository, path, &commit.sha)
                .await
                .into_diagnostic()?;
            let bytes = context
                .client
                .blob(&component.repository, &blob_sha)
                .await
                .into_diagnostic()?;
            let actual = git_blob_sha1(&bytes);
            if actual != blob_sha {
                return Err(miette::miette!(
                    "{path} at {} hashes to git blob {actual}, expected {blob_sha}",
                    commit.sha
                ));
            }
            Ok(Fetched {
                version: version.clone(),
                tag: tag.to_owned(),
                commit,
                digest: format!("sha256:{}", sha256_hex(&bytes)),
                digest_kind: DigestKind::GitBlob,
                source_ref: format!("git-blob:{blob_sha}"),
                bytes,
                release_url,
            })
        }
    }
}

pub(super) async fn release_notes(
    context: &Context,
    component: &Component,
    current: Option<&semver::Version>,
    target: &semver::Version,
) -> Vec<ReleaseNote> {
    let releases = match context
        .client
        .releases(
            &component.repository,
            context.catalog.settings.release_pages,
        )
        .await
    {
        Ok(releases) => releases,
        Err(error) => {
            eprintln!("warning: could not fetch release notes: {error}");
            return Vec::new();
        }
    };
    let mut selected: Vec<(semver::Version, ReleaseInfo)> = releases
        .into_iter()
        .filter(|release| !release.draft && !release.prerelease)
        .filter_map(|release| {
            let version = version::parse_tag(&release.tag, &component.tag_prefix)?;
            if &version > target {
                return None;
            }
            if current.is_some_and(|current| &version <= current) {
                return None;
            }
            Some((version, release))
        })
        .collect();
    if !selected.iter().any(|(version, _)| version == target) {
        let tag = format!("{}{target}", component.tag_prefix);
        if let Ok(release) = context.client.release(&component.repository, &tag).await
            && let Some(version) = version::parse_tag(&release.tag, &component.tag_prefix)
        {
            selected.push((version, release));
        }
    }
    selected.sort_by(|left, right| right.0.cmp(&left.0));
    selected
        .into_iter()
        .map(|(version, release)| ReleaseNote {
            version: version.to_string(),
            tag: release.tag.clone(),
            url: format!(
                "https://github.com/{}/releases/tag/{}",
                component.repository, release.tag
            ),
            body: release.body.filter(|body| !body.trim().is_empty()),
        })
        .collect()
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
