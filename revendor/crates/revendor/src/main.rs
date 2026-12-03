//! Command-line interface for `revendor`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::io::Read as _;
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use jiff::Timestamp;
use miette::IntoDiagnostic;
use revendor_core::catalog::{Catalog, Component, Preflight, Source};
use revendor_core::changeset::{self, BuildOptions, ChangeSet, Upstream};
use revendor_core::lock::{DigestKind, LOCK_FORMAT, Lock};
use revendor_core::model::{CommitInfo, ReleaseInfo, ReleaseNote};
use revendor_core::util::{git_blob_sha1, read_bytes, render, safe_join, sha256_hex};
use revendor_core::version::{self, Candidate};
use revendor_github::Client;

#[derive(Debug, Parser)]
#[command(
    name = "revendor",
    version,
    about = "Keep vendored upstream manifests in step with their releases"
)]
struct Cli {
    /// Repository root.
    #[arg(long, default_value = ".", global = true)]
    repo_root: PathBuf,
    /// Catalog path relative to the repository root.
    #[arg(long, default_value = "revendor/catalog.toml", global = true)]
    catalog: String,
    /// Emit machine-readable JSON where supported.
    #[arg(long, global = true)]
    json: bool,
    /// Commit the change set is planned against; defaults to the local HEAD.
    #[arg(long, global = true)]
    base: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Check the catalog, locks, files and references offline.
    Check,
    /// Show upstream versions and whether an update is available.
    Outdated {
        /// Only report this component.
        component: Option<String>,
        /// Include breaking versions in the report.
        #[arg(long)]
        allow_major: bool,
    },
    /// Build a change set for a component.
    Plan {
        /// Component name.
        component: String,
        /// Target version (without the tag prefix).
        #[arg(long, conflicts_with = "latest")]
        to: Option<String>,
        /// Select the newest allowed release.
        #[arg(long)]
        latest: bool,
        /// Allow breaking version bumps.
        #[arg(long)]
        allow_major: bool,
        /// Allow a release that removes CRDs, deleting stored resources.
        #[arg(long)]
        allow_crd_removal: bool,
        /// Ignore an open human pull request for this component.
        #[arg(long)]
        ignore_in_flight: bool,
        /// Force a fresh change set even if the bot pull request is mergeable.
        #[arg(long)]
        refresh: bool,
        /// Write the change set to this path instead of only printing it.
        #[arg(long)]
        changeset: Option<PathBuf>,
    },
    /// Apply a change set to the worktree.
    Apply {
        /// Change set path, or `-` for stdin.
        #[arg(long)]
        changeset: String,
    },
    /// Plan and apply an update in one step.
    Update {
        /// Component name.
        component: String,
        /// Target version (without the tag prefix).
        #[arg(long, conflicts_with = "latest")]
        to: Option<String>,
        /// Select the newest allowed release.
        #[arg(long)]
        latest: bool,
        /// Allow breaking version bumps.
        #[arg(long)]
        allow_major: bool,
        /// Allow a release that removes CRDs, deleting stored resources.
        #[arg(long)]
        allow_crd_removal: bool,
        /// Ignore an open human pull request for this component.
        #[arg(long)]
        ignore_in_flight: bool,
        /// Force a fresh change set even if the bot pull request is mergeable.
        #[arg(long)]
        refresh: bool,
        /// Skip the catalog's validation tasks.
        #[arg(long)]
        no_validate: bool,
    },
    /// Record the current vendored file in a lock without changing it.
    Adopt {
        /// Component name.
        component: String,
        /// Version currently vendored.
        #[arg(long)]
        to: String,
    },
    /// Re-download locked artifacts and prove the recorded digests.
    Verify {
        /// Only verify this component.
        component: Option<String>,
    },
    /// Publish a change set as a branch and pull request.
    Publish {
        /// Change set path, or `-` for stdin.
        #[arg(long)]
        changeset: String,
        /// Print what would happen without changing anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[tokio::main]
async fn main() -> miette::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_target(false)
        .init();
    let code = run(Cli::parse()).await?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

struct Context {
    root: PathBuf,
    catalog: Catalog,
    token: Option<String>,
    client: Client,
    base: Option<String>,
}

impl Context {
    fn load(cli: &Cli) -> miette::Result<Self> {
        let catalog = Catalog::load(&cli.repo_root, &cli.catalog)?;
        let token = revendor_github::discover_token();
        let client = Client::new(token.clone())?;
        Ok(Self {
            root: cli.repo_root.clone(),
            catalog,
            token,
            client,
            base: cli.base.clone(),
        })
    }

    fn component(&self, name: &str) -> miette::Result<&Component> {
        self.catalog
            .component(name)
            .ok_or_else(|| miette::miette!("unknown component {name:?}"))
    }

    fn base(&self) -> miette::Result<String> {
        if let Some(base) = &self.base {
            return Ok(base.clone());
        }
        let output = std::process::Command::new("git")
            .args(["-C", &self.root.to_string_lossy(), "rev-parse", "HEAD"])
            .output()
            .map_err(|error| miette::miette!("failed to run git: {error}"))?;
        if !output.status.success() {
            return Err(miette::miette!(
                "git rev-parse HEAD failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    fn lock(&self, name: &str) -> miette::Result<Option<Lock>> {
        let relative = Lock::path_for(&self.catalog.settings.lock_dir, name);
        let path = safe_join(&self.root, &relative)?;
        if !path.exists() {
            return Ok(None);
        }
        Ok(Some(Lock::load(&path, name)?))
    }
}

async fn run(cli: Cli) -> miette::Result<i32> {
    let context = Context::load(&cli)?;
    match cli.command {
        Command::Check => check(&context),
        Command::Outdated {
            component,
            allow_major,
        } => outdated(&context, component.as_deref(), allow_major, cli.json).await,
        Command::Plan {
            component,
            to,
            latest,
            allow_major,
            allow_crd_removal,
            ignore_in_flight,
            refresh,
            changeset,
        } => {
            let plan = plan(
                &context,
                &PlanRequest {
                    component: &component,
                    to: to.as_deref(),
                    latest,
                    policy: PlanPolicy {
                        allow_major,
                        allow_crd_removal,
                    },
                    ignore_in_flight,
                    refresh,
                },
            )
            .await?;
            let Some(plan) = plan else {
                return Ok(2);
            };
            match changeset {
                Some(path) => {
                    write_json(&path, &plan)?;
                    print_summary(&plan);
                }
                None if cli.json => {
                    println!("{}", serde_json::to_string_pretty(&plan).into_diagnostic()?);
                }
                None => {
                    print_summary(&plan);
                    println!("\n{}", plan.pr_body);
                }
            }
            Ok(0)
        }
        Command::Apply { changeset } => {
            let plan = read_changeset(&changeset)?;
            changeset::apply(&context.root, &plan)?;
            println!(
                "applied {} change(s) for {}",
                plan.files.len(),
                plan.component
            );
            Ok(0)
        }
        Command::Update {
            component,
            to,
            latest,
            allow_major,
            allow_crd_removal,
            ignore_in_flight,
            refresh,
            no_validate,
        } => {
            let name = component.clone();
            let plan = plan(
                &context,
                &PlanRequest {
                    component: &component,
                    to: to.as_deref(),
                    latest,
                    policy: PlanPolicy {
                        allow_major,
                        allow_crd_removal,
                    },
                    ignore_in_flight,
                    refresh,
                },
            )
            .await?;
            let Some(plan) = plan else {
                return Ok(2);
            };
            changeset::apply(&context.root, &plan)?;
            let definition = context.component(&name)?;
            if !no_validate {
                validate(definition)?;
            }
            print_summary(&plan);
            Ok(0)
        }
        Command::Adopt { component, to } => adopt(&context, &component, &to).await,
        Command::Verify { component } => verify(&context, component.as_deref()).await,
        Command::Publish { changeset, dry_run } => publish(&context, &changeset, dry_run).await,
    }
}

fn check(context: &Context) -> miette::Result<i32> {
    let issues = revendor_core::check::check(&context.root, &context.catalog)?;
    for issue in &issues {
        match &issue.component {
            Some(component) => eprintln!("::error component={component}::{}", issue.message),
            None => eprintln!("::error::{}", issue.message),
        }
    }
    if issues.is_empty() {
        println!(
            "{} component(s) checked, no issues",
            context.catalog.components.len()
        );
        Ok(0)
    } else {
        println!("{} issue(s) found", issues.len());
        Ok(1)
    }
}

#[derive(Debug)]
struct Evaluation {
    component: String,
    current: Option<semver::Version>,
    latest: Option<Candidate>,
    allowed: Option<Candidate>,
    status: EvaluationStatus,
}

#[derive(Debug)]
enum EvaluationStatus {
    Current,
    Update,
    Unlocked,
    NotReady(String),
    Refused,
    Held,
}

impl EvaluationStatus {
    fn label(&self) -> &'static str {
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

async fn evaluate(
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
        .await?;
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

async fn outdated(
    context: &Context,
    only: Option<&str>,
    allow_major: bool,
    json: bool,
) -> miette::Result<i32> {
    let now = Timestamp::now();
    let mut rows = Vec::new();
    for component in &context.catalog.components {
        if only.is_some_and(|name| name != component.name) {
            continue;
        }
        let evaluation = evaluate(context, component, allow_major, now).await?;
        rows.push(evaluation);
    }
    if json {
        let values: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "component": row.component,
                    "current": row.current.as_ref().map(ToString::to_string),
                    "latest": row.latest.as_ref().map(|candidate| candidate.version.to_string()),
                    "allowed": row.allowed.as_ref().map(|candidate| candidate.version.to_string()),
                    "status": row.status.label(),
                    "reason": match &row.status { EvaluationStatus::NotReady(reason) => Some(reason), _ => None },
                    "tag": row.allowed.as_ref().map(|candidate| candidate.tag.clone()),
                    "release_url": row.allowed.as_ref().and_then(|candidate| candidate.release_url.clone()),
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&values).into_diagnostic()?
        );
        return Ok(0);
    }
    println!(
        "{:<24} {:<12} {:<12} {:<12} STATUS",
        "COMPONENT", "CURRENT", "LATEST", "ALLOWED"
    );
    for row in &rows {
        let current = row
            .current
            .as_ref()
            .map_or_else(|| "-".to_owned(), ToString::to_string);
        let latest = row
            .latest
            .as_ref()
            .map_or_else(|| "-".to_owned(), |candidate| candidate.version.to_string());
        let allowed = row
            .allowed
            .as_ref()
            .map_or_else(|| "-".to_owned(), |candidate| candidate.version.to_string());
        let status = match &row.status {
            EvaluationStatus::NotReady(reason) => format!("not-ready ({reason})"),
            other => other.label().to_owned(),
        };
        println!(
            "{:<24} {:<12} {:<12} {:<12} {}",
            row.component, current, latest, allowed, status
        );
    }
    Ok(0)
}

async fn readiness(
    context: &Context,
    component: &Component,
    releases: &[ReleaseInfo],
    candidate: &Candidate,
    now: Timestamp,
) -> miette::Result<std::result::Result<(), String>> {
    let min_age = component.min_age_secs(&context.catalog.settings)?;
    let ready_after = version::parse_duration(&context.catalog.settings.ready_after)?;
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
                .await?;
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
        if !context.client.quay_tag_exists(repository, &tag).await? {
            return Ok(Err(format!("quay tag {repository}:{tag} does not exist")));
        }
    }
    Ok(Ok(()))
}

struct Fetched {
    version: semver::Version,
    tag: String,
    commit: CommitInfo,
    bytes: Vec<u8>,
    digest: String,
    digest_kind: DigestKind,
    source_ref: String,
    release_url: Option<String>,
}

async fn fetch(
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
            let release = context.client.release(&component.repository, tag).await?;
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
                .await?;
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
                .await?;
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
                .await?;
            let blob_sha = context
                .client
                .file_blob_sha(&component.repository, path, &commit.sha)
                .await?;
            let bytes = context
                .client
                .blob(&component.repository, &blob_sha)
                .await?;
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

#[derive(Clone, Copy)]
struct PlanPolicy {
    allow_major: bool,
    allow_crd_removal: bool,
}

struct PlanRequest<'a> {
    component: &'a str,
    to: Option<&'a str>,
    latest: bool,
    policy: PlanPolicy,
    ignore_in_flight: bool,
    refresh: bool,
}

async fn plan(context: &Context, request: &PlanRequest<'_>) -> miette::Result<Option<ChangeSet>> {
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
        Some(repo) => context.client.open_pulls(repo).await?,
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
                context.client.pull(target, candidate.number).await?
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
        if !context.client.quay_tag_exists(repository, &tag).await? {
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
    )?;
    Ok(Some(changeset))
}

async fn adopt(context: &Context, name: &str, text: &str) -> miette::Result<i32> {
    let component = context.component(name)?;
    let version: semver::Version = text
        .parse()
        .map_err(|error| miette::miette!("{text:?} is not a version: {error}"))?;
    let tag = format!("{}{text}", component.tag_prefix);
    let fetched = fetch(context, component, &version, &tag).await?;
    let file = component.file_for(text)?;
    let bytes = read_bytes(&context.root, &file)?;
    let digest = format!("sha256:{}", sha256_hex(&bytes));
    if digest != fetched.digest {
        return Err(miette::miette!(
            "{file} does not match upstream {tag}: hashes to {digest}, upstream is {}",
            fetched.digest
        ));
    }
    let existing = context.lock(name)?;
    let previous = Lock {
        format: LOCK_FORMAT,
        tool_version: env!("CARGO_PKG_VERSION").to_owned(),
        name: name.to_owned(),
        version: text.to_owned(),
        tag: fetched.tag.clone(),
        commit: fetched.commit.sha.clone(),
        verified: fetched.commit.verified,
        digest,
        digest_kind: fetched.digest_kind,
        source_ref: fetched.source_ref.clone(),
        file,
        size: bytes.len() as u64,
        hold: existing.is_some_and(|lock| lock.hold),
    };
    let notes = release_notes(context, component, None, &version).await;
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
    let base = context.base()?;
    let plan = changeset::build(
        &context.root,
        component,
        Some(&previous),
        &upstream,
        &BuildOptions {
            tool_version: env!("CARGO_PKG_VERSION"),
            lock_dir: &context.catalog.settings.lock_dir,
            base: &base,
            allow_crd_removal: false,
        },
    )?;
    changeset::apply(&context.root, &plan)?;
    print_summary(&plan);
    Ok(0)
}

async fn verify(context: &Context, only: Option<&str>) -> miette::Result<i32> {
    let mut failures = 0;
    for component in &context.catalog.components {
        if only.is_some_and(|name| name != component.name) {
            continue;
        }
        let Some(lock) = context.lock(&component.name)? else {
            eprintln!("::warning::{} has no lock", component.name);
            continue;
        };
        let version: semver::Version = lock
            .version
            .parse()
            .map_err(|error| miette::miette!("{}: {error}", component.name))?;
        let fetched = fetch(context, component, &version, &lock.tag).await?;
        let mut ok = true;
        if fetched.commit.sha != lock.commit {
            eprintln!(
                "::error component={}::tag {} resolves to {}, lock records {}",
                component.name, lock.tag, fetched.commit.sha, lock.commit
            );
            ok = false;
        }
        if fetched.source_ref != lock.source_ref {
            eprintln!(
                "::error component={}::upstream source is {}, lock records {}",
                component.name, fetched.source_ref, lock.source_ref
            );
            ok = false;
        }
        match read_bytes(&context.root, &lock.file) {
            Ok(bytes) => {
                let digest = format!("sha256:{}", sha256_hex(&bytes));
                if digest != lock.digest || bytes.len() as u64 != lock.size {
                    eprintln!(
                        "::error component={}::{} does not match the lock",
                        component.name, lock.file
                    );
                    ok = false;
                }
            }
            Err(error) => {
                eprintln!("::error component={}::{error}", component.name);
                ok = false;
            }
        }
        if fetched.digest != lock.digest {
            eprintln!(
                "::error component={}::{} hashes to {}, lock records {}",
                component.name, lock.file, fetched.digest, lock.digest
            );
            ok = false;
        }
        if lock.verified && !fetched.commit.verified {
            eprintln!(
                "::error component={}::commit {} was verified, now reports unverified",
                component.name, lock.commit
            );
            ok = false;
        }
        if ok {
            println!("{}: {} verified", component.name, lock.version);
        } else {
            failures += 1;
        }
    }
    Ok(i32::from(failures != 0))
}

async fn publish(context: &Context, changeset: &str, dry_run: bool) -> miette::Result<i32> {
    let plan = read_changeset(changeset)?;
    let branch = format!("vendor/{}", plan.component);
    let target = context
        .catalog
        .settings
        .publish_repository
        .as_deref()
        .ok_or_else(|| miette::miette!("catalog settings.publish_repository is not set"))?;
    if dry_run {
        println!(
            "would publish {} to {branch} on {target}: {}",
            plan.component, plan.pr_title
        );
        return Ok(0);
    }
    let token = context
        .token
        .clone()
        .ok_or_else(|| miette::miette!("no GitHub token found; set REVENDOR_TOKEN"))?;
    let client = Client::new(Some(token))?;
    let outcome = client
        .publish(target, &context.catalog.settings.default_branch, &plan)
        .await?;
    println!(
        "{} #{}: {}",
        if outcome.created { "opened" } else { "updated" },
        outcome.pr_number,
        outcome.pr_url
    );
    Ok(0)
}

fn read_changeset(path: &str) -> miette::Result<ChangeSet> {
    let text = if path == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| miette::miette!("failed to read stdin: {error}"))?;
        text
    } else {
        std::fs::read_to_string(path)
            .map_err(|error| miette::miette!("failed to read {path}: {error}"))?
    };
    serde_json::from_str(&text).into_diagnostic()
}

fn write_json(path: &Path, plan: &ChangeSet) -> miette::Result<()> {
    let text = serde_json::to_string_pretty(plan).into_diagnostic()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| miette::miette!("failed to create {}: {error}", parent.display()))?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text)
        .map_err(|error| miette::miette!("failed to write {}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, path)
        .map_err(|error| miette::miette!("failed to write {}: {error}", path.display()))?;
    Ok(())
}

fn print_summary(plan: &ChangeSet) {
    let previous = plan.previous_version.as_deref().unwrap_or("none");
    println!(
        "{}: {previous} -> {} ({})",
        plan.component, plan.version, plan.commit_title
    );
    for change in &plan.files {
        println!("  {} {}", change_kind(change), change.path());
    }
    if !plan.summary.crds_removed.is_empty() {
        println!("  CRDs removed: {}", plan.summary.crds_removed.join(", "));
    }
}

fn change_kind(change: &changeset::FileChange) -> &'static str {
    match change {
        changeset::FileChange::Write { .. } => "write",
        changeset::FileChange::Delete { .. } => "delete",
    }
}

fn validate(component: &Component) -> miette::Result<()> {
    for task in &component.validate {
        println!("running mise run {task}");
        let status = std::process::Command::new("mise")
            .args(["run", task])
            .status()
            .map_err(|error| miette::miette!("failed to run mise: {error}"))?;
        if !status.success() {
            return Err(miette::miette!("validation task {task} failed"));
        }
    }
    Ok(())
}

async fn release_notes(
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
