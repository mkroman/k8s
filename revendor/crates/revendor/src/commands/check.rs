//! The offline `check` command.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;

use miette::Result;
use revendor_core::check::{self, CheckIssue};
use revendor_core::dependency_lock::{DependencyLock, DependencyOccurrenceLock};
use revendor_live::{DiscoveredDependency, DiscoveredOccurrence};

use super::live::{locator_label, pin_label, representation_label};
use crate::context::{Context, resolve_repo_path_without_symlinks};

/// Checks the catalog, locks, files, references and owned globs offline.
pub(super) fn run(context: &Context) -> Result<i32> {
    use miette::IntoDiagnostic as _;

    let core_issues: Vec<CheckIssue> =
        check::check(&context.root, &context.catalog).into_diagnostic()?;
    let (live_issues, live_summary) = check_live(context)?;
    for issue in &core_issues {
        match &issue.component {
            Some(component) => eprintln!("::error component={component}::{}", issue.message),
            None => eprintln!("::error::{}", issue.message),
        }
    }
    for issue in &live_issues {
        issue.print();
    }
    let total = core_issues.len() + live_issues.len();
    if total == 0 {
        if let Some(summary) = live_summary {
            println!(
                "{} component(s), {} live dependencies, {} dependency lock(s) checked, no issues",
                context.catalog.components.len(),
                summary.dependencies,
                summary.locks
            );
        } else {
            println!(
                "{} component(s) checked, no issues",
                context.catalog.components.len()
            );
        }
        Ok(0)
    } else if let Some(summary) = live_summary {
        println!(
            "{total} issue(s) found; {} component(s), {} live dependencies, {} dependency lock(s) checked",
            context.catalog.components.len(),
            summary.dependencies,
            summary.locks
        );
        Ok(1)
    } else {
        println!("{total} issue(s) found");
        Ok(1)
    }
}

struct LiveSummary {
    dependencies: usize,
    locks: usize,
}

struct LiveIssue {
    dependency: Option<String>,
    message: String,
}

impl LiveIssue {
    fn new(dependency: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            dependency: dependency.map(ToOwned::to_owned),
            message: message.into(),
        }
    }

    fn print(&self) {
        match &self.dependency {
            Some(dependency) => eprintln!("::error dependency={dependency}::{}", self.message),
            None => eprintln!("::error::{}", self.message),
        }
    }
}

#[derive(Default)]
struct LoadedLocks {
    seen: BTreeSet<String>,
    loaded: BTreeMap<String, DependencyLock>,
    count: usize,
}

const fn has_live_configuration(context: &Context) -> bool {
    !context.catalog.declarations.is_empty()
        || !context.catalog.managers.enable.is_empty()
        || !context.catalog.managers.exclude_paths.is_empty()
}

fn check_live(context: &Context) -> Result<(Vec<LiveIssue>, Option<LiveSummary>)> {
    if !has_live_configuration(context) {
        return Ok((Vec::new(), None));
    }

    let mut issues = Vec::new();
    let lock_dir_relative = context.catalog.settings.dependency_lock_dir.as_str();
    let lock_dir_usable = if context.catalog.settings.dependency_lock_dir
        == context.catalog.settings.lock_dir
    {
        issues.push(LiveIssue::new(
                None,
                format!(
                    "dependency_lock_dir {lock_dir_relative} must differ from component lock_dir {}; refusing to read component locks as dependency locks",
                    context.catalog.settings.lock_dir
                ),
            ));
        false
    } else {
        true
    };

    let (lock_dir, lock_dir_usable) = if lock_dir_usable {
        match resolve_repo_path_without_symlinks(&context.root, lock_dir_relative) {
            Ok(Some((path, metadata))) if metadata.is_dir() => (Some(path), true),
            Ok(Some((path, _))) => {
                let shown = path.strip_prefix(&context.root).unwrap_or(&path);
                issues.push(LiveIssue::new(
                    None,
                    format!(
                        "dependency lock directory {} is not a directory",
                        shown.display()
                    ),
                ));
                (None, false)
            }
            Ok(None) => (None, true),
            Err(error) => {
                issues.push(LiveIssue::new(None, error.to_string()));
                (None, false)
            }
        }
    } else {
        (None, false)
    };

    let discovery = match revendor_live::discover(&context.root, &context.catalog) {
        Ok(discovery) => Some(discovery),
        Err(error) => {
            issues.push(LiveIssue::new(
                None,
                format!("live dependency discovery failed: {error}"),
            ));
            None
        }
    };
    let dependency_locks = if lock_dir_usable {
        let (locks, lock_issues) = match lock_dir.as_deref() {
            Some(lock_dir) => load_dependency_locks(context, lock_dir)?,
            None => (LoadedLocks::default(), Vec::new()),
        };
        issues.extend(lock_issues);
        if let Some(discovery) = &discovery {
            check_discovered_against_locks(
                discovery,
                &locks,
                lock_dir_relative,
                &context.catalog.settings.dependencies,
                &mut issues,
            );
        }
        locks
    } else {
        LoadedLocks::default()
    };

    let summary = LiveSummary {
        dependencies: discovery
            .as_ref()
            .map_or(0, |discovery| discovery.dependencies.len()),
        locks: dependency_locks.count,
    };
    Ok((issues, Some(summary)))
}

fn read_lock_entries(
    lock_dir: &std::path::Path,
    lock_dir_relative: &str,
) -> Result<Option<Vec<(std::path::PathBuf, std::fs::FileType)>>> {
    let mut entries = Vec::new();
    match std::fs::read_dir(lock_dir) {
        Ok(read_entries) => {
            for entry in read_entries {
                let entry = entry.map_err(|error| {
                    miette::miette!(
                        "cannot read dependency lock directory {lock_dir_relative}: {error}"
                    )
                })?;
                let file_type = entry.file_type().map_err(|error| {
                    miette::miette!(
                        "cannot inspect dependency lock entry in {lock_dir_relative}: {error}"
                    )
                })?;
                entries.push((entry.path(), file_type));
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(miette::miette!(
                "cannot read dependency lock directory {lock_dir_relative}: {error}"
            ));
        }
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(Some(entries))
}

fn load_dependency_locks(
    context: &Context,
    lock_dir: &std::path::Path,
) -> Result<(LoadedLocks, Vec<LiveIssue>)> {
    let lock_dir_relative = context.catalog.settings.dependency_lock_dir.as_str();
    let mut locks = LoadedLocks::default();
    let mut issues = Vec::new();

    let Some(entries) = read_lock_entries(lock_dir, lock_dir_relative)? else {
        return Ok((locks, issues));
    };

    let mut paths = Vec::new();
    for (path, file_type) in entries {
        let relative = repository_relative_path(&context.root, &path);
        let is_toml = path.extension().and_then(std::ffi::OsStr::to_str) == Some("toml");
        if file_type.is_symlink() {
            if is_toml {
                locks.count += 1;
                let stem = path
                    .file_stem()
                    .and_then(std::ffi::OsStr::to_str)
                    .map(ToOwned::to_owned);
                if let Some(stem) = &stem {
                    locks.seen.insert(stem.clone());
                }
                issues.push(LiveIssue::new(
                    stem.as_deref(),
                    format!("dependency lock {relative} is a symlink; refusing to follow"),
                ));
            } else {
                issues.push(LiveIssue::new(
                    None,
                    format!(
                        "dependency lock directory {lock_dir_relative} contains symlink {relative}; refusing to follow"
                    ),
                ));
            }
            continue;
        }
        if !is_toml {
            continue;
        }
        if !file_type.is_file() {
            locks.count += 1;
            let stem = path
                .file_stem()
                .and_then(std::ffi::OsStr::to_str)
                .map(ToOwned::to_owned);
            if let Some(stem) = &stem {
                locks.seen.insert(stem.clone());
            }
            issues.push(LiveIssue::new(
                stem.as_deref(),
                format!("dependency lock {relative} is not a regular file"),
            ));
            continue;
        }
        paths.push(path);
    }

    for path in paths {
        locks.count += 1;
        let Some(stem) = path.file_stem().and_then(std::ffi::OsStr::to_str) else {
            let relative = repository_relative_path(&context.root, &path);
            issues.push(LiveIssue::new(
                None,
                format!("dependency lock {relative} has no usable stem"),
            ));
            continue;
        };
        let stem = stem.to_owned();
        locks.seen.insert(stem.clone());
        match context.dependency_lock(&stem) {
            Ok(Some(lock)) => {
                locks.loaded.insert(stem, lock);
            }
            Ok(None) => issues.push(LiveIssue::new(
                Some(&stem),
                "dependency lock file disappeared while checking",
            )),
            Err(error) => issues.push(LiveIssue::new(
                Some(&stem),
                format!("dependency lock {stem:?}: {error}"),
            )),
        }
    }
    Ok((locks, issues))
}

fn repository_relative_path(root: &std::path::Path, path: &std::path::Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn check_discovered_against_locks(
    discovery: &revendor_live::Discovery,
    dependency_locks: &LoadedLocks,
    lock_dir_relative: &str,
    dependency_defaults: &revendor_core::DependencySettings,
    issues: &mut Vec<LiveIssue>,
) {
    for (name, lock) in &dependency_locks.loaded {
        if let Some(dependency) = discovery
            .dependencies
            .iter()
            .find(|dependency| dependency.name.as_str() == name.as_str())
        {
            check_occurrences(name, lock, dependency, dependency_defaults, issues);
        } else {
            issues.push(LiveIssue::new(
                Some(name),
                format!("dependency lock has no matching discovered dependency: {name:?}"),
            ));
        }
    }
    for dependency in &discovery.dependencies {
        if !dependency.declarations.is_empty() && !dependency_locks.seen.contains(&dependency.name)
        {
            let path = DependencyLock::path_for(lock_dir_relative, &dependency.name);
            issues.push(LiveIssue::new(
                Some(&dependency.name),
                format!(
                    "no dependency lock at {path}; live dependency adoption is not implemented yet"
                ),
            ));
        }
    }
}

fn check_occurrences(
    name: &str,
    lock: &DependencyLock,
    dependency: &DiscoveredDependency,
    dependency_defaults: &revendor_core::DependencySettings,
    issues: &mut Vec<LiveIssue>,
) {
    let expected_recipe_hash = match revendor_live::recipe_hash(dependency, dependency_defaults) {
        Ok(hash) => hash,
        Err(error) => {
            issues.push(LiveIssue::new(
                Some(name),
                format!("cannot compute dependency recipe hash: {error}"),
            ));
            return;
        }
    };
    if lock.recipe_hash != expected_recipe_hash {
        issues.push(LiveIssue::new(
            Some(name),
            format!(
                "dependency recipe drifted: lock recipe_hash {} does not match expected recipe_hash {expected_recipe_hash}",
                lock.recipe_hash
            ),
        ));
    }
    for locked in &lock.occurrences {
        let label = locator_label(&locked.locator);
        let Some(discovered) = dependency.occurrences.iter().find(|occurrence| {
            occurrence.file.as_str() == locked.file.as_str() && occurrence.locator == locked.locator
        }) else {
            issues.push(LiveIssue::new(
                Some(name),
                format!(
                    "locked occurrence in {} at {label} is missing from discovered occurrences",
                    locked.file
                ),
            ));
            continue;
        };
        let differences = occurrence_differences(locked, discovered);
        if !differences.is_empty() {
            issues.push(LiveIssue::new(
                Some(name),
                format!(
                    "locked occurrence in {} at {label} drifted from discovery: {}",
                    locked.file,
                    differences.join("; ")
                ),
            ));
        }
    }
}

fn occurrence_differences(
    locked: &DependencyOccurrenceLock,
    discovered: &DiscoveredOccurrence,
) -> Vec<String> {
    let mut differences = Vec::new();
    if locked.adapter != discovered.adapter {
        differences.push(format!(
            "adapter: locked {} discovered {}",
            locked.adapter, discovered.adapter
        ));
    }
    if locked.adapter_version != discovered.adapter_version {
        differences.push(format!(
            "adapter_version: locked {} discovered {}",
            locked.adapter_version, discovered.adapter_version
        ));
    }
    if locked.representation != discovered.representation {
        differences.push(format!(
            "representation: locked {} discovered {}",
            representation_label(locked.representation),
            representation_label(discovered.representation)
        ));
    }
    if locked.pin != discovered.pin {
        differences.push(format!(
            "pin: locked {} discovered {}",
            pin_label(locked.pin),
            pin_label(discovered.pin)
        ));
    }
    compare_observed_field(
        &mut differences,
        "artifact",
        locked.artifact.as_deref(),
        discovered.artifact.as_deref(),
    );
    compare_observed_field(
        &mut differences,
        "observed.raw",
        Some(locked.observed.raw.as_str()),
        Some(discovered.observed.raw.as_str()),
    );
    compare_observed_field(
        &mut differences,
        "observed.version",
        locked.observed.version.as_deref(),
        discovered.observed.version.as_deref(),
    );
    compare_observed_field(
        &mut differences,
        "observed.tag",
        locked.observed.tag.as_deref(),
        discovered.observed.tag.as_deref(),
    );
    compare_observed_field(
        &mut differences,
        "observed.digest",
        locked.observed.digest.as_deref(),
        discovered.observed.digest.as_deref(),
    );
    differences
}

fn compare_observed_field(
    differences: &mut Vec<String>,
    field: &str,
    locked: Option<&str>,
    discovered: Option<&str>,
) {
    if locked == discovered {
        return;
    }
    differences.push(format!(
        "{field}: locked {} discovered {}",
        locked.unwrap_or("none"),
        discovered.unwrap_or("none")
    ));
}
