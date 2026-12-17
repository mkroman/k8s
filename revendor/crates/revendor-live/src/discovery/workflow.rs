//! GitHub Actions manager discovery for image `env` variables.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use revendor_core::{
    Catalog, OccurrenceLocator, PinPolicy, Representation, WorkflowEnvLayout, WorkflowScope,
};

use super::observed::{observed_image, observed_parts, pin_policy};
use super::tree;
use super::{
    Collector, DependencySpec, DiscoveredOccurrence, DiscoveryError, oci_dependency,
    read_repository_text,
};
use crate::digest::Digest;
use crate::oci::{ImageTag, OciReference};
use crate::validation::valid_env_name;
use crate::yaml::{Node, YamlDocument};

const WORKFLOW_ENV_ADAPTER: &str = "github-actions.workflow.image-env";

pub(super) fn discover(
    root: &Path,
    catalog: &Catalog,
    files: &[String],
    collector: &mut Collector,
) -> Result<(), DiscoveryError> {
    for file in files {
        if catalog.managers.is_path_excluded(file) || !is_workflow_file(file) {
            continue;
        }
        let source = read_repository_text(root, file, "<document>")?;
        let document = YamlDocument::parse(&source).map_err(|error| {
            DiscoveryError::diagnostic(
                file,
                "<document>",
                format!("invalid YAML workflow file: {error}"),
            )
        })?;
        discover_workflow(file, &document, collector)?;
    }
    Ok(())
}

fn is_workflow_file(file: &str) -> bool {
    let Some(rest) = file.strip_prefix(".github/workflows/") else {
        return false;
    };
    !rest.is_empty()
        && !rest.contains('/')
        && Path::new(rest).extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("yaml") || extension.eq_ignore_ascii_case("yml")
        })
}

struct PendingOccurrence {
    spec: DependencySpec,
    occurrence: DiscoveredOccurrence,
}

struct EnvScope {
    candidates: Vec<PendingOccurrence>,
}

struct JobScopes {
    scope: Option<EnvScope>,
    steps: Vec<EnvScope>,
    step_shadow_keys: BTreeSet<String>,
}

fn discover_workflow(
    file: &str,
    document: &YamlDocument<'_>,
    collector: &mut Collector,
) -> Result<(), DiscoveryError> {
    let root = document.root_node();
    let Some(root_mapping) = tree::mapping(root) else {
        return Ok(());
    };
    let workflow_scope = tree::mapping_entry(root_mapping, "env").map(|env| {
        let parsed = parse_env(env);
        EnvScope {
            candidates: discover_scope_candidates(file, &WorkflowScope::Workflow {}, &parsed.vars),
        }
    });
    let mut workflow_shadow_keys = BTreeSet::new();
    let jobs_data = tree::mapping_entry(root_mapping, "jobs")
        .and_then(tree::mapping)
        .map_or_default(|all_jobs| collect_job_scopes(file, all_jobs, &mut workflow_shadow_keys));
    let mut pending = Vec::new();
    if let Some(workflow_scope) = workflow_scope {
        for candidate in workflow_scope.candidates {
            if !is_shadowed(&candidate.occurrence, &workflow_shadow_keys) {
                pending.push(candidate);
            }
        }
    }
    for job in jobs_data {
        if let Some(scope) = job.scope {
            for candidate in scope.candidates {
                if !is_shadowed(&candidate.occurrence, &job.step_shadow_keys) {
                    pending.push(candidate);
                }
            }
        }
        for step in job.steps {
            pending.extend(step.candidates);
        }
    }
    for candidate in pending {
        collector.add_occurrence(&candidate.spec, candidate.occurrence)?;
    }
    Ok(())
}

fn collect_job_scopes(
    file: &str,
    all_jobs: &crate::yaml::Mapping,
    workflow_shadow_keys: &mut BTreeSet<String>,
) -> Vec<JobScopes> {
    let mut jobs_data = Vec::new();
    for job_entry in &all_jobs.entries {
        if job_entry.merge {
            continue;
        }
        let Some(current_job) = tree::mapping(&job_entry.value) else {
            continue;
        };
        let job = &job_entry.key;
        let job_valid = valid_scope_name(job);
        let mut scope = None;
        if let Some(env) = tree::mapping_entry(current_job, "env") {
            let parsed = parse_env(env);
            workflow_shadow_keys.extend(parsed.keys.iter().cloned());
            if job_valid {
                scope = Some(EnvScope {
                    candidates: discover_scope_candidates(
                        file,
                        &WorkflowScope::Job { job: job.clone() },
                        &parsed.vars,
                    ),
                });
            }
        }
        let mut steps = Vec::new();
        let mut step_shadow_keys = BTreeSet::new();
        if let Some(steps_node) = tree::mapping_entry(current_job, "steps")
            && let Some(step_items) = tree::sequence(steps_node)
        {
            let names: Vec<StepNames> = step_items.items.iter().map(StepNames::from_node).collect();
            let identifiers = unique_step_identifiers(&names);
            for (index, step) in step_items.items.iter().enumerate() {
                let Some(step_mapping) = tree::mapping(step) else {
                    continue;
                };
                let Some(env) = tree::mapping_entry(step_mapping, "env") else {
                    continue;
                };
                let parsed = parse_env(env);
                step_shadow_keys.extend(parsed.keys.iter().cloned());
                workflow_shadow_keys.extend(parsed.keys.iter().cloned());
                let Some(step_identifier) = identifiers.get(index).and_then(Option::as_deref)
                else {
                    continue;
                };
                if !job_valid {
                    continue;
                }
                steps.push(EnvScope {
                    candidates: discover_scope_candidates(
                        file,
                        &WorkflowScope::Step {
                            job: job.clone(),
                            step: step_identifier.to_owned(),
                        },
                        &parsed.vars,
                    ),
                });
            }
        }
        jobs_data.push(JobScopes {
            scope,
            steps,
            step_shadow_keys,
        });
    }
    jobs_data
}

fn is_shadowed(occurrence: &DiscoveredOccurrence, narrower_keys: &BTreeSet<String>) -> bool {
    let OccurrenceLocator::WorkflowEnv { layout, .. } = &occurrence.locator else {
        return false;
    };
    match layout {
        WorkflowEnvLayout::Inline { env } => narrower_keys.contains(env),
        WorkflowEnvLayout::SplitImageDigest {
            image_env,
            digest_env,
        } => narrower_keys.contains(image_env) || narrower_keys.contains(digest_env),
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env,
            tag_env,
            digest_env,
        } => {
            narrower_keys.contains(repository_env)
                || narrower_keys.contains(tag_env)
                || narrower_keys.contains(digest_env)
        }
    }
}

struct StepNames {
    id: Option<String>,
    name: Option<String>,
}

impl StepNames {
    fn from_node(node: &Node) -> Self {
        let Some(mapping) = tree::mapping(node) else {
            return Self {
                id: None,
                name: None,
            };
        };
        Self {
            id: tree::mapping_entry(mapping, "id")
                .and_then(tree::literal_scalar)
                .map(str::to_owned),
            name: tree::mapping_entry(mapping, "name")
                .and_then(tree::literal_scalar)
                .map(str::to_owned),
        }
    }
}

fn unique_step_identifiers(steps: &[StepNames]) -> Vec<Option<String>> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for step in steps {
        let mut candidates = BTreeSet::new();
        if let Some(id) = step.id.as_deref()
            && valid_scope_name(id)
        {
            candidates.insert(id);
        }
        if let Some(name) = step.name.as_deref()
            && valid_scope_name(name)
        {
            candidates.insert(name);
        }
        for candidate in candidates {
            *counts.entry(candidate).or_default() += 1;
        }
    }
    steps
        .iter()
        .map(|step| {
            if let Some(id) = step.id.as_deref()
                && counts.get(id) == Some(&1)
            {
                return Some(id.to_owned());
            }
            if let Some(name) = step.name.as_deref()
                && counts.get(name) == Some(&1)
            {
                return Some(name.to_owned());
            }
            None
        })
        .collect()
}

fn valid_scope_name(value: &str) -> bool {
    !value.trim().is_empty() && value.trim() == value && !value.chars().any(char::is_control)
}

struct EnvVar<'a> {
    name: String,
    value: &'a str,
}

struct ParsedEnv<'a> {
    keys: BTreeSet<String>,
    vars: Vec<EnvVar<'a>>,
}

fn parse_env(env_node: &Node) -> ParsedEnv<'_> {
    let mut keys = BTreeSet::new();
    let mut vars = Vec::new();
    let Some(mapping) = tree::mapping(env_node) else {
        return ParsedEnv { keys, vars };
    };
    for entry in &mapping.entries {
        if entry.merge {
            continue;
        }
        keys.insert(entry.key.clone());
        if !valid_env_name(&entry.key) {
            continue;
        }
        let Some(value) = tree::literal_scalar(&entry.value) else {
            continue;
        };
        vars.push(EnvVar {
            name: entry.key.clone(),
            value,
        });
    }
    ParsedEnv { keys, vars }
}

fn discover_scope_candidates(
    file: &str,
    scope: &WorkflowScope,
    vars: &[EnvVar<'_>],
) -> Vec<PendingOccurrence> {
    let mut consumed: BTreeSet<String> = BTreeSet::new();
    let mut candidates = Vec::new();
    discover_repository_tag_digest(file, scope, vars, &mut consumed, &mut candidates);
    discover_image_digest(file, scope, vars, &mut consumed, &mut candidates);
    discover_inline_images(file, scope, vars, &consumed, &mut candidates);
    candidates
}

fn find_var<'vars, 'value>(
    vars: &'vars [EnvVar<'value>],
    desired: &str,
) -> Option<&'vars EnvVar<'value>> {
    if let Some(found) = vars.iter().find(|var| var.name == desired) {
        return Some(found);
    }
    let mut matches = vars
        .iter()
        .filter(|var| var.name.eq_ignore_ascii_case(desired));
    let first = matches.next()?;
    if matches.next().is_some() {
        None
    } else {
        Some(first)
    }
}

fn find_sibling<'vars, 'value>(
    vars: &'vars [EnvVar<'value>],
    prefix: &str,
    base: &str,
    suffix: &str,
) -> Option<&'vars EnvVar<'value>> {
    if prefix.is_empty() {
        find_var(vars, suffix).or_else(|| find_var(vars, &format!("{base}_{suffix}")))
    } else {
        find_var(vars, &format!("{prefix}_{suffix}"))
    }
}

fn image_var_prefix(name: &str) -> Option<String> {
    let upper = name.to_ascii_uppercase();
    if upper == "IMAGE" {
        return Some(String::new());
    }
    if !upper.ends_with("IMAGE") || name.len() <= "IMAGE".len() {
        return None;
    }
    let cut = name.len() - "IMAGE".len();
    if !name.is_char_boundary(cut) {
        return None;
    }
    let prefix = name[..cut].trim_end_matches('_');
    if prefix.is_empty() {
        None
    } else {
        Some(prefix.to_owned())
    }
}

fn repository_var_prefix(name: &str) -> Option<String> {
    let upper = name.to_ascii_uppercase();
    if upper == "REPOSITORY" {
        return Some(String::new());
    }
    if !upper.ends_with("REPOSITORY") || name.len() <= "REPOSITORY".len() {
        return None;
    }
    let cut = name.len() - "REPOSITORY".len();
    if !name.is_char_boundary(cut) {
        return None;
    }
    let prefix = name[..cut].trim_end_matches('_');
    if prefix.is_empty() {
        None
    } else {
        Some(prefix.to_owned())
    }
}

fn discover_repository_tag_digest(
    file: &str,
    scope: &WorkflowScope,
    vars: &[EnvVar<'_>],
    consumed: &mut BTreeSet<String>,
    candidates: &mut Vec<PendingOccurrence>,
) {
    for repository_var in vars {
        if consumed.contains(&repository_var.name) {
            continue;
        }
        let Some(prefix) = repository_var_prefix(&repository_var.name) else {
            continue;
        };
        let Some(tag_var) = find_sibling(vars, &prefix, "REPOSITORY", "TAG") else {
            continue;
        };
        let Some(digest_var) = find_sibling(vars, &prefix, "REPOSITORY", "DIGEST") else {
            continue;
        };
        if tag_var.name == repository_var.name
            || digest_var.name == repository_var.name
            || tag_var.name == digest_var.name
            || consumed.contains(&tag_var.name)
            || consumed.contains(&digest_var.name)
        {
            continue;
        }
        let Ok(repository) = OciReference::parse(repository_var.value) else {
            continue;
        };
        if repository.tag().is_some() || repository.digest().is_some() {
            continue;
        }
        let Ok(tag) = ImageTag::parse(tag_var.value) else {
            continue;
        };
        let Ok(digest) = Digest::parse(digest_var.value) else {
            continue;
        };
        let raw = format!("{}:{}", repository.render_repository(), tag.as_str());
        let occurrence = DiscoveredOccurrence {
            file: file.to_owned(),
            adapter: WORKFLOW_ENV_ADAPTER.to_owned(),
            adapter_version: 1,
            locator: OccurrenceLocator::WorkflowEnv {
                scope: scope.clone(),
                layout: WorkflowEnvLayout::SplitRepositoryTagDigest {
                    repository_env: repository_var.name.clone(),
                    tag_env: tag_var.name.clone(),
                    digest_env: digest_var.name.clone(),
                },
            },
            representation: Representation::Image,
            pin: Some(PinPolicy::TagAndDigest),
            artifact: None,
            observed: observed_parts(raw, Some(tag.as_str()), Some(digest.as_str())),
        };
        candidates.push(PendingOccurrence {
            spec: oci_dependency(&repository),
            occurrence,
        });
        consumed.insert(repository_var.name.clone());
        consumed.insert(tag_var.name.clone());
        consumed.insert(digest_var.name.clone());
    }
}

fn discover_image_digest(
    file: &str,
    scope: &WorkflowScope,
    vars: &[EnvVar<'_>],
    consumed: &mut BTreeSet<String>,
    candidates: &mut Vec<PendingOccurrence>,
) {
    for image_var in vars {
        if consumed.contains(&image_var.name) {
            continue;
        }
        let Some(prefix) = image_var_prefix(&image_var.name) else {
            continue;
        };
        let Some(digest_var) = find_sibling(vars, &prefix, "IMAGE", "DIGEST") else {
            continue;
        };
        if digest_var.name == image_var.name || consumed.contains(&digest_var.name) {
            continue;
        }
        let Ok(reference) = OciReference::parse(image_var.value) else {
            continue;
        };
        if reference.digest().is_some() {
            continue;
        }
        let Ok(digest) = Digest::parse(digest_var.value) else {
            continue;
        };
        let pin = if reference.tag().is_some() {
            PinPolicy::TagAndDigest
        } else {
            PinPolicy::Digest
        };
        let raw = if reference.tag().is_some() {
            reference.render_repository_with_tag()
        } else {
            reference.render_repository()
        };
        let tag = reference.tag().map(ImageTag::as_str);
        let occurrence = DiscoveredOccurrence {
            file: file.to_owned(),
            adapter: WORKFLOW_ENV_ADAPTER.to_owned(),
            adapter_version: 1,
            locator: OccurrenceLocator::WorkflowEnv {
                scope: scope.clone(),
                layout: WorkflowEnvLayout::SplitImageDigest {
                    image_env: image_var.name.clone(),
                    digest_env: digest_var.name.clone(),
                },
            },
            representation: Representation::Image,
            pin: Some(pin),
            artifact: None,
            observed: observed_parts(raw, tag, Some(digest.as_str())),
        };
        candidates.push(PendingOccurrence {
            spec: oci_dependency(&reference),
            occurrence,
        });
        consumed.insert(image_var.name.clone());
        consumed.insert(digest_var.name.clone());
    }
}

fn discover_inline_images(
    file: &str,
    scope: &WorkflowScope,
    vars: &[EnvVar<'_>],
    consumed: &BTreeSet<String>,
    candidates: &mut Vec<PendingOccurrence>,
) {
    for var in vars {
        if consumed.contains(&var.name) || !image_like_env_name(&var.name) {
            continue;
        }
        let upper = var.name.to_ascii_uppercase();
        if upper.ends_with("DIGEST") || Digest::parse(var.value).is_ok() {
            continue;
        }
        let Ok(reference) = OciReference::parse(var.value) else {
            continue;
        };
        let Some(pin) = pin_policy(&reference) else {
            continue;
        };
        let occurrence = DiscoveredOccurrence {
            file: file.to_owned(),
            adapter: WORKFLOW_ENV_ADAPTER.to_owned(),
            adapter_version: 1,
            locator: OccurrenceLocator::WorkflowEnv {
                scope: scope.clone(),
                layout: WorkflowEnvLayout::Inline {
                    env: var.name.clone(),
                },
            },
            representation: Representation::Image,
            pin: Some(pin),
            artifact: None,
            observed: observed_image(&reference, var.value.to_owned()),
        };
        candidates.push(PendingOccurrence {
            spec: oci_dependency(&reference),
            occurrence,
        });
    }
}

fn image_like_env_name(name: &str) -> bool {
    name.to_ascii_lowercase().contains("image")
}
