//! `gix`-backed Git history access for change scopes.
//!
//! The repository is discovered once, the base/head range is resolved from
//! explicit revisions or the GitHub Actions context, and the two trees are
//! diffed and scanned for chart and Kustomization roots. No `git` executable is
//! invoked. Every failure in this module is reported as uncertainty so the
//! caller can fail closed with a full run.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use gix::Id;
use gix::ObjectId;
use gix::Repository as GixRepository;
use gix::bstr::{BStr, ByteSlice};
use gix::diff::{Options, Rewrites};
use serde_json::Value;

use astrarium_suite::Revision;

use super::ChangesRequest;
use super::config::validate_config_path;
use super::event::GitHubContext;
use super::model::{RepoPath, Target};
use super::scope::Discovery;

/// A resolved base..head range with its changed paths and discovered units.
pub(crate) struct ResolvedChanges {
    pub(crate) base: ObjectId,
    pub(crate) head: ObjectId,
    pub(crate) changed_paths: BTreeSet<RepoPath>,
    pub(crate) base_units: Discovery,
    pub(crate) head_units: Discovery,
    pub(crate) config_paths: Vec<RepoPath>,
}

/// A fail-closed uncertainty while resolving or collecting changes.
#[derive(Clone, Debug)]
pub(crate) struct Uncertainty {
    pub(crate) message: String,
    pub(crate) base: Option<ObjectId>,
    pub(crate) head: Option<ObjectId>,
}

impl Uncertainty {
    fn new(message: impl Into<String>, base: Option<ObjectId>, head: Option<ObjectId>) -> Self {
        Self {
            message: message.into(),
            base,
            head,
        }
    }
}

/// Collects base/head trees, changed paths and discovered units.
pub(crate) fn collect_blocking(
    request: &ChangesRequest,
    github: &GitHubContext,
    root: Option<&Path>,
) -> Result<ResolvedChanges, Uncertainty> {
    let root = discovery_root(root)?;
    let repo = discover_repository(&root, &request.config_path)
        .map_err(|message| Uncertainty::new(message, None, None))?;
    let work_dir = repo
        .workdir()
        .ok_or_else(|| Uncertainty::new("repository has no work tree", None, None))?
        .to_path_buf();

    let head_spec = request.head.as_ref().map_or("HEAD", Revision::as_str);
    let head = resolve_commit(&repo, head_spec).map_err(|message| {
        Uncertainty::new(
            format!("cannot resolve head revision {head_spec:?}: {message}"),
            None,
            None,
        )
    })?;

    match repo.is_shallow() {
        Ok(true) => {
            return Err(Uncertainty::new(
                "repository has shallow history; cannot determine a reliable diff",
                None,
                Some(head),
            ));
        }
        Ok(false) => {}
        Err(error) => {
            return Err(Uncertainty::new(
                format!("cannot inspect shallow history state: {error}"),
                None,
                Some(head),
            ));
        }
    }

    let base = resolve_base(&repo, request, github, head)?;
    collect_range(&repo, &work_dir, request, base, head)
}

/// Returns the best-effort base and head commits for `--all` output.
pub(crate) fn best_effort_range(
    request: &ChangesRequest,
    root: Option<&Path>,
) -> (Option<ObjectId>, Option<ObjectId>) {
    let Ok(root) = discovery_root(root) else {
        return (None, None);
    };
    let Ok(repo) = discover_repository(&root, &request.config_path) else {
        return (None, None);
    };
    let head_spec = request.head.as_ref().map_or("HEAD", Revision::as_str);
    let head = resolve_commit(&repo, head_spec).ok();
    let base = request.base.as_ref().map_or_else(
        || {
            head.and_then(|head| {
                parent_ids(&repo, head)
                    .ok()
                    .and_then(|parents| parents.first().copied())
            })
        },
        |spec| {
            resolve_commit(&repo, spec.as_str()).ok().and_then(|tip| {
                head.and_then(|head| match repo.merge_base(tip, head) {
                    Ok(Some(base)) => Some(base.detach()),
                    Ok(None) | Err(_) => None,
                })
            })
        },
    );
    (base, head)
}

fn discovery_root(root: Option<&Path>) -> Result<PathBuf, Uncertainty> {
    root.map_or_else(
        || {
            std::env::current_dir().map_err(|error| {
                Uncertainty::new(
                    format!("cannot determine current directory: {error}"),
                    None,
                    None,
                )
            })
        },
        |root| Ok(root.to_path_buf()),
    )
}

fn discover_repository(root: &Path, config_path: &Path) -> Result<GixRepository, String> {
    match gix::discover(root) {
        Ok(repo) => Ok(repo),
        Err(first_error) => {
            let absolute_config = if config_path.is_absolute() {
                config_path.to_path_buf()
            } else {
                root.join(config_path)
            };
            let fallback = absolute_config
                .parent()
                .and_then(|parent| gix::discover(parent).ok());
            fallback.map_or_else(
                || {
                    Err(format!(
                        "failed to discover a Git repository at {}: {first_error}",
                        root.display()
                    ))
                },
                Ok,
            )
        }
    }
}

fn resolve_base(
    repo: &GixRepository,
    request: &ChangesRequest,
    github: &GitHubContext,
    head: ObjectId,
) -> Result<ObjectId, Uncertainty> {
    if request.base.is_some() || request.head.is_some() {
        return resolve_explicit_base(repo, request, head);
    }
    if request.github {
        return resolve_github_base(repo, github, head);
    }
    let parents =
        parent_ids(repo, head).map_err(|message| Uncertainty::new(message, None, Some(head)))?;
    parents.first().copied().ok_or_else(|| {
        Uncertainty::new(
            "head commit has no parent; pass --base to select a diff base",
            None,
            Some(head),
        )
    })
}

fn resolve_explicit_base(
    repo: &GixRepository,
    request: &ChangesRequest,
    head: ObjectId,
) -> Result<ObjectId, Uncertainty> {
    if let Some(spec) = &request.base {
        let tip = resolve_commit(repo, spec.as_str()).map_err(|message| {
            Uncertainty::new(
                format!(
                    "cannot resolve base revision {:?}: {message}",
                    spec.as_str()
                ),
                None,
                Some(head),
            )
        })?;
        return merge_base(
            repo,
            tip,
            head,
            &format!("base revision {:?}", spec.as_str()),
        );
    }

    let parents =
        parent_ids(repo, head).map_err(|message| Uncertainty::new(message, None, Some(head)))?;
    parents.first().copied().ok_or_else(|| {
        Uncertainty::new(
            "head commit has no parent; pass --base to select a diff base",
            None,
            Some(head),
        )
    })
}

fn resolve_github_base(
    repo: &GixRepository,
    github: &GitHubContext,
    head: ObjectId,
) -> Result<ObjectId, Uncertainty> {
    let event_name = github.event_name.as_deref().unwrap_or("");
    match event_name {
        "pull_request" => resolve_pull_request(repo, github, head),
        "push" => resolve_push(repo, github, head),
        other => Err(Uncertainty::new(
            format!("unsupported or missing GitHub event {other:?}; running the full scope"),
            None,
            Some(head),
        )),
    }
}

fn resolve_pull_request(
    repo: &GixRepository,
    github: &GitHubContext,
    head: ObjectId,
) -> Result<ObjectId, Uncertainty> {
    let parents =
        parent_ids(repo, head).map_err(|message| Uncertainty::new(message, None, Some(head)))?;
    if parents.len() >= 2 {
        return Ok(parents[0]);
    }

    if let Some(base_ref) = github.base_ref.as_deref().filter(|value| !value.is_empty()) {
        let branch = base_ref.strip_prefix("refs/heads/").unwrap_or(base_ref);
        for spec in [
            format!("refs/remotes/origin/{branch}"),
            format!("origin/{branch}"),
        ] {
            let Ok(tip) = resolve_commit(repo, &spec) else {
                continue;
            };
            match repo.merge_base(tip, head) {
                Ok(Some(base)) => return Ok(base.detach()),
                Ok(None) => break,
                Err(error) => {
                    return Err(Uncertainty::new(
                        format!("cannot compute merge base with {spec}: {error}"),
                        Some(tip),
                        Some(head),
                    ));
                }
            }
        }
    }

    let event = github.read_event().map_err(|message| {
        Uncertainty::new(
            format!("cannot read pull_request event payload: {message}"),
            None,
            Some(head),
        )
    })?;
    let base_sha = event
        .pointer("/pull_request/base/sha")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && !is_zero_oid(value))
        .ok_or_else(|| {
            Uncertainty::new(
                "pull_request event payload has no usable pull_request.base.sha",
                None,
                Some(head),
            )
        })?;
    let tip = resolve_commit(repo, base_sha).map_err(|message| {
        Uncertainty::new(
            format!("cannot resolve pull_request.base.sha {base_sha:?}: {message}"),
            None,
            Some(head),
        )
    })?;
    merge_base(repo, tip, head, "pull_request.base.sha")
}

fn resolve_push(
    repo: &GixRepository,
    github: &GitHubContext,
    head: ObjectId,
) -> Result<ObjectId, Uncertainty> {
    let event = github.read_event().map_err(|message| {
        Uncertainty::new(
            format!("cannot read push event payload: {message}"),
            None,
            Some(head),
        )
    })?;
    let before = event
        .get("before")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && !is_zero_oid(value))
        .ok_or_else(|| {
            Uncertainty::new(
                "push event payload has no usable previous commit",
                None,
                Some(head),
            )
        })?;
    resolve_commit(repo, before).map_err(|message| {
        Uncertainty::new(
            format!("cannot resolve push before commit {before:?}: {message}"),
            None,
            Some(head),
        )
    })
}

fn merge_base(
    repo: &GixRepository,
    base_tip: ObjectId,
    head: ObjectId,
    label: &str,
) -> Result<ObjectId, Uncertainty> {
    match repo.merge_base(base_tip, head) {
        Ok(Some(base)) => Ok(base.detach()),
        Ok(None) => Err(Uncertainty::new(
            format!("no common ancestor between {label} and head"),
            Some(base_tip),
            Some(head),
        )),
        Err(error) => Err(Uncertainty::new(
            format!("cannot compute merge base for {label}: {error}"),
            Some(base_tip),
            Some(head),
        )),
    }
}

fn collect_range(
    repo: &GixRepository,
    work_dir: &Path,
    request: &ChangesRequest,
    base: ObjectId,
    head: ObjectId,
) -> Result<ResolvedChanges, Uncertainty> {
    let base_tree = peel_tree(repo, base, "base")
        .map_err(|message| Uncertainty::new(message, Some(base), Some(head)))?;
    let head_tree = peel_tree(repo, head, "head")
        .map_err(|message| Uncertainty::new(message, Some(base), Some(head)))?;

    let options = Options::default().with_rewrites(Some(Rewrites::default()));
    let changes = repo
        .diff_tree_to_tree(Some(&base_tree), &head_tree, options)
        .map_err(|error| {
            Uncertainty::new(
                format!("cannot diff base and head trees: {error}"),
                Some(base),
                Some(head),
            )
        })?;

    let mut changed_paths = BTreeSet::new();
    for change in changes {
        if change.entry_mode().is_tree() {
            continue;
        }
        insert_changed_path(&mut changed_paths, change.location(), base, head)?;
        insert_changed_path(&mut changed_paths, change.source_location(), base, head)?;
    }

    let base_units = discover_units(&base_tree, base, head)?;
    let head_units = discover_units(&head_tree, base, head)?;
    let config_paths =
        relative_config_paths(&base_tree, &head_tree, work_dir, &request.config_path)
            .map_err(|message| Uncertainty::new(message, Some(base), Some(head)))?;

    Ok(ResolvedChanges {
        base,
        head,
        changed_paths,
        base_units,
        head_units,
        config_paths,
    })
}

fn peel_tree<'repo>(
    repo: &'repo GixRepository,
    commit: ObjectId,
    role: &str,
) -> Result<gix::Tree<'repo>, String> {
    repo.find_object(commit)
        .map_err(|error| format!("cannot read {role} commit: {error}"))?
        .peel_to_tree()
        .map_err(|error| format!("cannot peel {role} commit to a tree: {error}"))
}

fn insert_changed_path(
    paths: &mut BTreeSet<RepoPath>,
    location: &BStr,
    base: ObjectId,
    head: ObjectId,
) -> Result<(), Uncertainty> {
    if location.is_empty() {
        return Ok(());
    }
    let text = location
        .to_str()
        .map_err(|_| Uncertainty::new("changed path is not valid UTF-8", Some(base), Some(head)))?;
    let path = RepoPath::new(text.to_owned()).map_err(|error| {
        Uncertainty::new(
            format!("changed path is not normalized: {error}"),
            Some(base),
            Some(head),
        )
    })?;
    paths.insert(path);
    Ok(())
}

fn discover_units(
    tree: &gix::Tree<'_>,
    base: ObjectId,
    head: ObjectId,
) -> Result<Discovery, Uncertainty> {
    let entries = tree.traverse().breadthfirst.files().map_err(|error| {
        Uncertainty::new(
            format!("cannot read tree entries: {error}"),
            Some(base),
            Some(head),
        )
    })?;

    let mut discovery = Discovery::default();
    for entry in entries {
        let path = entry.filepath.to_str().map_err(|_| {
            Uncertainty::new("tree entry path is not valid UTF-8", Some(base), Some(head))
        })?;
        let (directory, file_name) = path
            .rsplit_once('/')
            .map_or((".", path), |(directory, name)| (directory, name));
        let is_chart = file_name == "Chart.yaml";
        let is_kustomization = matches!(file_name, "kustomization.yaml" | "kustomization.yml");
        if !is_chart && !is_kustomization {
            continue;
        }
        let target = Target::new(directory.to_owned()).map_err(|error| {
            Uncertainty::new(
                format!("tree entry has an invalid unit path: {error}"),
                Some(base),
                Some(head),
            )
        })?;
        if is_chart {
            discovery.charts.insert(target.clone());
        }
        if is_kustomization {
            discovery.kustomizations.insert(target);
        }
    }
    Ok(discovery)
}

/// Resolves the requested config path to a repository-relative path.
///
/// The requested path must already be clean: `.` and `..` components are
/// rejected before any resolution or reading so OS traversal and repository
/// tracking cannot diverge. Precise diff tracking is used only when every raw
/// component is an ordinary non-symlink tree entry in both trees and an
/// ordinary non-symlink entry in the work tree. Symlinks, non-tree
/// intermediate entries, non-blob final entries, paths outside the work tree
/// and inspection failures are rejected so evaluation fails closed as
/// uncertain instead of trying to follow arbitrary chains.
fn relative_config_paths(
    base_tree: &gix::Tree<'_>,
    head_tree: &gix::Tree<'_>,
    work_dir: &Path,
    config_path: &Path,
) -> Result<Vec<RepoPath>, String> {
    let canonical_work_dir = fs::canonicalize(work_dir).map_err(|error| {
        format!(
            "cannot resolve repository work tree {}: {error}",
            work_dir.display()
        )
    })?;
    let requested_relative = lexical_config_path(config_path, work_dir, &canonical_work_dir)?;

    reject_tree_symlinks(base_tree, &requested_relative, "base", config_path)?;
    reject_tree_symlinks(head_tree, &requested_relative, "head", config_path)?;
    reject_disk_symlinks(&canonical_work_dir, &requested_relative, config_path)?;

    let path = repo_path_from_relative(&requested_relative, "changes config path")?;
    Ok(vec![path])
}

fn reject_tree_symlinks(
    tree: &gix::Tree<'_>,
    relative: &Path,
    label: &str,
    config_path: &Path,
) -> Result<(), String> {
    let mut prefix = PathBuf::new();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(part) = component else {
            return Err("changes config path is not a normalized repository path".to_owned());
        };
        prefix.push(part);
        let is_final = components.peek().is_none();
        let entry = tree.lookup_entry_by_path(&prefix).map_err(|error| {
            format!(
                "cannot inspect changes config path {} in the {label} tree: {error}",
                config_path.display()
            )
        })?;
        let Some(entry) = entry else {
            return Ok(());
        };
        if entry.mode().is_link() {
            return Err(symlink_config_error(
                &prefix,
                &format!("the {label} tree"),
                config_path,
            ));
        }
        if is_final {
            if !entry.mode().is_blob() {
                return Err(format!(
                    "changes config {} is not a regular file in the {label} tree (entry mode {}); refusing to track it",
                    config_path.display(),
                    entry.mode().as_str()
                ));
            }
        } else if !entry.mode().is_tree() {
            return Err(format!(
                "changes config {} traverses non-directory entry {} in the {label} tree (entry mode {}); refusing to track it",
                config_path.display(),
                prefix.display(),
                entry.mode().as_str()
            ));
        }
    }
    Ok(())
}

fn reject_disk_symlinks(
    canonical_work_dir: &Path,
    relative: &Path,
    config_path: &Path,
) -> Result<(), String> {
    let mut prefix = PathBuf::new();
    let mut current_absolute = canonical_work_dir.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err("changes config path is not a normalized repository path".to_owned());
        };
        prefix.push(part);
        current_absolute.push(part);
        let metadata = fs::symlink_metadata(&current_absolute).map_err(|error| {
            format!(
                "cannot resolve changes config {} at {}: {error}",
                config_path.display(),
                prefix.display()
            )
        })?;
        if metadata.file_type().is_symlink() {
            return Err(symlink_config_error(
                &prefix,
                "the repository work tree",
                config_path,
            ));
        }
    }
    Ok(())
}

fn symlink_config_error(component: &Path, location: &str, config_path: &Path) -> String {
    format!(
        "changes config {} uses symbolic link {} in {location}; symlinked config paths are not tracked and fail closed because they may resolve outside the repository work tree",
        config_path.display(),
        component.display()
    )
}

fn lexical_config_path(
    config_path: &Path,
    work_dir: &Path,
    canonical_work_dir: &Path,
) -> Result<PathBuf, String> {
    validate_config_path(config_path).map_err(|error| error.to_string())?;
    let relative = if config_path.is_absolute() {
        config_path
            .strip_prefix(work_dir)
            .or_else(|_| config_path.strip_prefix(canonical_work_dir))
            .map_err(|_| {
                format!(
                    "changes config {} is outside the repository work tree",
                    config_path.display()
                )
            })?
    } else {
        config_path
    };
    let mut components = relative.components();
    let first = components.next();
    let Some(Component::Normal(_)) = first else {
        return Err("changes config path does not name a repository file".to_owned());
    };
    if components.any(|component| !matches!(component, Component::Normal(_))) {
        return Err("changes config path is not a clean relative repository path".to_owned());
    }
    Ok(relative.to_path_buf())
}

fn repo_path_from_relative(path: &Path, kind: &str) -> Result<RepoPath, String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let part = part
                    .to_str()
                    .ok_or_else(|| format!("{kind} is not valid UTF-8"))?;
                parts.push(part);
            }
            _ => return Err(format!("{kind} is not a normalized repository path")),
        }
    }
    if parts.is_empty() {
        return Err(format!("{kind} resolves to the repository root"));
    }
    RepoPath::new(parts.join("/")).map_err(|error| error.to_string())
}
fn resolve_commit(repo: &GixRepository, spec: &str) -> Result<ObjectId, String> {
    let id = repo
        .rev_parse_single(spec)
        .map_err(|error| format!("cannot resolve {spec:?}: {error}"))?;
    let commit = repo
        .find_object(id)
        .map_err(|error| format!("cannot read revision {spec:?}: {error}"))?
        .peel_to_commit()
        .map_err(|error| format!("revision {spec:?} is not a commit: {error}"))?;
    Ok(commit.id)
}

fn parent_ids(repo: &GixRepository, commit: ObjectId) -> Result<Vec<ObjectId>, String> {
    let commit = repo
        .find_commit(commit)
        .map_err(|error| format!("cannot read head commit: {error}"))?;
    Ok(commit.parent_ids().map(Id::detach).collect())
}

fn is_zero_oid(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte == b'0')
}
