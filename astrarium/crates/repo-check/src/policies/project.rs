//! `AppProject` admission, namespace declarations and root/sync policies.
//!
//! Projects are built from the rendered `AppProject` manifests of the `apps`
//! chart and the `argo-cd/overlays/production` overlay, so chart defaults
//! materialized by the templates (empty cluster whitelists, default namespace
//! blacklists, and so on) are evaluated directly. Applications come from the
//! rendered `apps` chart, including list generators of rendered
//! `ApplicationSet` templates expanded using their element values.
//!
//! Matchers follow Argo CD's app-project contract: resource lists use Go
//! `filepath.Match` semantics without leading-`!` negation, sourceRepos and
//! destinations use Argo glob matching with leading `!` denial patterns,
//! sourceRepos normalizes Git URLs like `git.NormalizeGitURL`, and destinations
//! mirror Argo `isDestinationMatched` (always-compared namespace, server-or-
//! name cluster match, deny-entry veto across entries). Namespaced resource
//! lists match only group/kind (the optional `name` field is ignored), and
//! cluster resource whitelists must be present and non-empty. Malformed matcher
//! fields are reported and fail closed.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use super::policy_finding;
use super::scope::{ResourceScope, ScopeResolver};
use crate::render::Profile;
use crate::report::Finding;

/// Namespaces that are built into the cluster or managed outside the `apps`
/// chart and are intentionally exempt from namespace declaration checks.
///
/// `kube-system` is pre-existing in every cluster and is used by
/// `sealed-secrets` and the `cert-manager` project; the chart never manages
/// it. Every other destination namespace must be declared in rendered
/// `Namespace` objects from the `apps` chart, `argo-cd/overlays/production`, or
/// an application's production render (such as `cnpg-system`).
const EXEMPT_NAMESPACES: &[&str] = &["kube-system"];

/// One `AppProject` resource matcher entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResourceMatcher {
    group: String,
    kind: String,
    name: Option<String>,
}

impl ResourceMatcher {
    fn matches(&self, scope: ResourceScope, group: &str, kind: &str, name: &str) -> bool {
        let group_matches = glob_filepath_matches(&self.group, group);
        let kind_matches = glob_filepath_matches(&self.kind, kind);
        let name_matches = match scope {
            ResourceScope::Namespaced => true,
            ResourceScope::Cluster => self
                .name
                .as_deref()
                .is_none_or(|pattern| glob_filepath_matches(pattern, name)),
        };
        group_matches && kind_matches && name_matches
    }
}

/// An Application or `AppProject` destination.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Destination {
    /// Destination namespace pattern.
    pub(crate) namespace: Option<String>,
    /// Destination cluster server pattern.
    pub(crate) server: Option<String>,
    /// Destination cluster name pattern.
    pub(crate) name: Option<String>,
}

impl Destination {
    fn declaration_namespace(&self) -> Option<&str> {
        self.namespace
            .as_deref()
            .filter(|namespace| concrete_namespace(namespace))
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(namespace) = &self.namespace {
            parts.push(format!("namespace {namespace:?}"));
        }
        if let Some(server) = &self.server {
            parts.push(format!("server {server:?}"));
        }
        if let Some(name) = &self.name {
            parts.push(format!("name {name:?}"));
        }
        if parts.is_empty() {
            "destination".to_owned()
        } else {
            format!("destination {}", parts.join(", "))
        }
    }
}

fn parse_destination(value: &Value) -> Option<Destination> {
    let object = value.as_object()?;
    Some(Destination {
        namespace: destination_field(object, "namespace"),
        server: destination_field(object, "server"),
        name: destination_field(object, "name"),
    })
}

fn destination_field(object: &Map<String, Value>, field: &str) -> Option<String> {
    object
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// A rendered `AppProject`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Project {
    pub(crate) name: String,
    source_repos: Vec<String>,
    destinations: Vec<Destination>,
    cluster_whitelist: Option<Vec<ResourceMatcher>>,
    cluster_blacklist: Option<Vec<ResourceMatcher>>,
    namespace_whitelist: Option<Vec<ResourceMatcher>>,
    namespace_blacklist: Option<Vec<ResourceMatcher>>,
    malformed_matchers: Vec<(&'static str, &'static str)>,
}

const fn resource_matcher_fields(scope: ResourceScope) -> (&'static str, &'static str) {
    match scope {
        ResourceScope::Cluster => ("clusterResourceWhitelist", "clusterResourceBlacklist"),
        ResourceScope::Namespaced => ("namespaceResourceWhitelist", "namespaceResourceBlacklist"),
    }
}

impl Project {
    pub(crate) fn allows_destination(&self, destination: &Destination) -> bool {
        let requested_name = destination.name.as_deref().unwrap_or_default();
        let requested_server = destination.server.as_deref().unwrap_or_default();
        let requested_namespace = destination.namespace.as_deref().unwrap_or_default();
        let mut any_matched = false;
        for item in &self.destinations {
            let item_name = item.name.as_deref().unwrap_or_default();
            let item_server = item.server.as_deref().unwrap_or_default();
            let item_namespace = item.namespace.as_deref().unwrap_or_default();
            let name_matched =
                !requested_name.is_empty() && glob_match_argo(item_name, requested_name, true, &[]);
            let server_matched = !requested_server.is_empty()
                && glob_match_argo(item_server, requested_server, true, &[]);
            let namespace_matched = glob_match_argo(item_namespace, requested_namespace, true, &[]);
            if namespace_matched {
                if let Some(denied_name) = item_name.strip_prefix('!')
                    && !requested_name.is_empty()
                    && glob_match_raw(denied_name, requested_name, &[], true).unwrap_or(false)
                {
                    return false;
                }
                if let Some(denied_server) = item_server.strip_prefix('!')
                    && !requested_server.is_empty()
                    && glob_match_raw(denied_server, requested_server, &[], true).unwrap_or(false)
                {
                    return false;
                }
            }
            let matched = (server_matched || name_matched) && namespace_matched;
            let name_or_server_deny = ((!name_matched && is_deny_pattern(item_name))
                || (!server_matched && is_deny_pattern(item_server)))
                && namespace_matched;
            let namespace_deny = !namespace_matched
                && is_deny_pattern(item_namespace)
                && (server_matched || name_matched);
            if matched {
                any_matched = true;
            } else if name_or_server_deny || namespace_deny {
                return false;
            }
        }
        any_matched
    }

    pub(crate) fn allows_repo(&self, repo_url: &str) -> bool {
        let normalized_source = normalize_git_url(repo_url);
        let mut any_matched = false;
        for pattern in &self.source_repos {
            let normalized = pattern.strip_prefix('!').map_or_else(
                || normalize_git_url(pattern),
                |rest| format!("!{}", normalize_git_url(rest)),
            );
            let matched = glob_match_argo(&normalized, &normalized_source, true, &['/']);
            if matched {
                any_matched = true;
            } else if is_deny_pattern(&normalized) {
                return false;
            }
        }
        any_matched
    }

    fn malformed_for(&self, scope: ResourceScope) -> Option<&'static str> {
        let (whitelist_field, blacklist_field) = resource_matcher_fields(scope);
        self.malformed_matchers
            .iter()
            .find(|(field, _reason)| *field == whitelist_field || *field == blacklist_field)
            .map(|(field, _reason)| *field)
    }

    fn resource_decision(
        &self,
        scope: ResourceScope,
        group: &str,
        kind: &str,
        name: &str,
    ) -> Result<(), &'static str> {
        if let Some(field) = self.malformed_for(scope) {
            return Err(field);
        }
        let (whitelist_field, blacklist_field) = resource_matcher_fields(scope);
        let (whitelist, blacklist) = match scope {
            ResourceScope::Cluster => (&self.cluster_whitelist, &self.cluster_blacklist),
            ResourceScope::Namespaced => (&self.namespace_whitelist, &self.namespace_blacklist),
        };
        let whitelisted = match (scope, whitelist) {
            (ResourceScope::Namespaced, None) => true,
            (_, Some(entries)) => {
                !entries.is_empty()
                    && entries
                        .iter()
                        .any(|entry| entry.matches(scope, group, kind, name))
            }
            (ResourceScope::Cluster, None) => false,
        };
        if !whitelisted {
            return Err(whitelist_field);
        }
        let blacklisted = blacklist.as_ref().is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry.matches(scope, group, kind, name))
        });
        if blacklisted {
            return Err(blacklist_field);
        }
        Ok(())
    }

    pub(crate) fn allows_resource(
        &self,
        scope: ResourceScope,
        group: &str,
        kind: &str,
        name: &str,
    ) -> bool {
        self.resource_decision(scope, group, kind, name).is_ok()
    }

    fn denial_reason(
        &self,
        scope: ResourceScope,
        group: &str,
        kind: &str,
        name: &str,
    ) -> &'static str {
        match self.resource_decision(scope, group, kind, name) {
            Ok(()) => match scope {
                ResourceScope::Cluster => "cluster resource rules",
                ResourceScope::Namespaced => "namespace resource rules",
            },
            Err(field) => field,
        }
    }

    pub(crate) fn malformed_matchers(&self) -> &[(&'static str, &'static str)] {
        &self.malformed_matchers
    }
}

/// Where a rendered Application came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ApplicationOrigin {
    /// A direct `Application` rendered by the `apps` chart.
    Direct,
    /// An `Application` expanded from an `ApplicationSet` list generator.
    ApplicationSet {
        /// The parent `ApplicationSet` metadata name.
        set: String,
    },
}

/// A rendered (or expanded) Application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Application {
    pub(crate) name: String,
    pub(crate) project: String,
    pub(crate) destination: Option<Destination>,
    pub(crate) source_repos: Vec<String>,
    pub(crate) source_paths: Vec<String>,
    pub(crate) sync_policy: Option<Value>,
    pub(crate) origin: ApplicationOrigin,
}

/// A rendered `ApplicationSet` expansion problem reported by the policy stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExpansionIssue {
    /// The `ApplicationSet` subject.
    pub(crate) subject: String,
    /// The deterministic problem description.
    pub(crate) message: String,
}

/// Parses all rendered `AppProject` documents into an index by name.
pub(crate) fn parse_projects(docs: &[Value]) -> BTreeMap<String, Project> {
    let mut projects = BTreeMap::new();
    for doc in docs {
        let Some(project) = parse_project(doc) else {
            continue;
        };
        projects.insert(project.name.clone(), project);
    }
    projects
}

fn parse_project(doc: &Value) -> Option<Project> {
    if doc.get("kind").and_then(Value::as_str) != Some("AppProject") {
        return None;
    }
    let name = doc
        .pointer("/metadata/name")
        .and_then(Value::as_str)?
        .to_owned();
    let spec = doc.get("spec").and_then(Value::as_object);
    let source_repos = spec
        .and_then(|spec| spec.get("sourceRepos"))
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        });
    let destinations = spec
        .and_then(|spec| spec.get("destinations"))
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |entries| {
            entries.iter().filter_map(parse_destination).collect()
        });
    let mut malformed_matchers = Vec::new();
    let cluster_whitelist =
        parse_matcher_field(spec, "clusterResourceWhitelist", &mut malformed_matchers);
    let cluster_blacklist =
        parse_matcher_field(spec, "clusterResourceBlacklist", &mut malformed_matchers);
    let namespace_whitelist =
        parse_matcher_field(spec, "namespaceResourceWhitelist", &mut malformed_matchers);
    let namespace_blacklist =
        parse_matcher_field(spec, "namespaceResourceBlacklist", &mut malformed_matchers);
    Some(Project {
        name,
        source_repos,
        destinations,
        cluster_whitelist,
        cluster_blacklist,
        namespace_whitelist,
        namespace_blacklist,
        malformed_matchers,
    })
}

fn parse_matcher_field(
    spec: Option<&Map<String, Value>>,
    field: &'static str,
    malformed: &mut Vec<(&'static str, &'static str)>,
) -> Option<Vec<ResourceMatcher>> {
    match parse_matchers(spec, field) {
        Ok(matchers) => matchers,
        Err(reason) => {
            malformed.push((field, reason));
            None
        }
    }
}

fn parse_matchers(
    spec: Option<&Map<String, Value>>,
    field: &str,
) -> Result<Option<Vec<ResourceMatcher>>, &'static str> {
    let Some(spec) = spec else {
        return Ok(None);
    };
    let Some(value) = spec.get(field) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(entries) = value.as_array() else {
        return Err("must be an array of resource matcher objects or null");
    };
    let mut matchers = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(entry) = entry.as_object() else {
            return Err("entries must be resource matcher objects");
        };
        matchers.push(ResourceMatcher {
            group: matcher_string(entry, "group")?,
            kind: matcher_string(entry, "kind")?,
            name: matcher_optional_string(entry, "name")?,
        });
    }
    Ok(Some(matchers))
}

fn matcher_string(entry: &Map<String, Value>, field: &str) -> Result<String, &'static str> {
    match entry.get(field) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(value)) => Ok(value.clone()),
        Some(_) => Err("matcher group/kind fields must be strings"),
    }
}

fn matcher_optional_string(
    entry: &Map<String, Value>,
    field: &str,
) -> Result<Option<String>, &'static str> {
    match entry.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if value.is_empty() => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err("matcher name field must be a string"),
    }
}

/// Extracts direct Applications and expands rendered `ApplicationSet` list
/// generators into Applications, reporting unsupported or malformed
/// generators and templates fail-closed.
pub(crate) fn extract_applications(docs: &[Value]) -> (Vec<Application>, Vec<ExpansionIssue>) {
    let mut applications = Vec::new();
    let mut issues = Vec::new();
    for doc in docs {
        match doc.get("kind").and_then(Value::as_str) {
            Some("Application") => {
                if let Some(application) = parse_application(doc, ApplicationOrigin::Direct) {
                    applications.push(application);
                }
            }
            Some("ApplicationSet") => {
                expand_application_set(doc, &mut applications, &mut issues);
            }
            _ => {}
        }
    }
    (applications, issues)
}

/// Finds one direct Application by metadata name in rendered documents.
pub(crate) fn find_direct_application(docs: &[Value], name: &str) -> Option<Application> {
    docs.iter().find_map(|doc| {
        (doc.get("kind").and_then(Value::as_str) == Some("Application")
            && doc.pointer("/metadata/name").and_then(Value::as_str) == Some(name))
        .then(|| parse_application(doc, ApplicationOrigin::Direct))
        .flatten()
    })
}

fn expand_application_set(
    doc: &Value,
    applications: &mut Vec<Application>,
    issues: &mut Vec<ExpansionIssue>,
) {
    let Some(set_name) = doc.pointer("/metadata/name").and_then(Value::as_str) else {
        issues.push(ExpansionIssue {
            subject: "ApplicationSet".to_owned(),
            message: "rendered ApplicationSet is missing metadata.name".to_owned(),
        });
        return;
    };
    let subject = format!("ApplicationSet/{set_name}");
    let Some(template) = doc
        .pointer("/spec/template")
        .filter(|value| value.is_object())
    else {
        issues.push(ExpansionIssue {
            subject,
            message: "ApplicationSet has a missing or malformed spec.template".to_owned(),
        });
        return;
    };
    let Some(generators) = doc.pointer("/spec/generators").and_then(Value::as_array) else {
        issues.push(ExpansionIssue {
            subject,
            message: "ApplicationSet has a missing spec.generators list".to_owned(),
        });
        return;
    };
    if generators.is_empty() {
        issues.push(ExpansionIssue {
            subject,
            message: "ApplicationSet spec.generators is empty".to_owned(),
        });
        return;
    }
    let set_namespace = doc
        .pointer("/metadata/namespace")
        .and_then(Value::as_str)
        .map(str::to_owned);
    for (generator_index, generator) in generators.iter().enumerate() {
        let Some(generator_object) = generator.as_object() else {
            issues.push(ExpansionIssue {
                subject: subject.clone(),
                message: format!("spec.generators[{generator_index}] must be an object"),
            });
            continue;
        };
        if let Some(list) = generator_object.get("list") {
            expand_list_generator(
                list,
                generator_index,
                template,
                set_name,
                set_namespace.as_deref(),
                applications,
                issues,
                &subject,
            );
        } else if generator_object.is_empty() {
            issues.push(ExpansionIssue {
                subject: subject.clone(),
                message: format!("spec.generators[{generator_index}] is empty"),
            });
        }
        let mut unsupported: Vec<&str> = generator_object
            .keys()
            .map(String::as_str)
            .filter(|key| *key != "list")
            .collect();
        unsupported.sort_unstable();
        if !unsupported.is_empty() {
            issues.push(ExpansionIssue {
                subject: subject.clone(),
                message: format!(
                    "spec.generators[{generator_index}] uses unsupported generator type(s): {}",
                    unsupported.join(", ")
                ),
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn expand_list_generator(
    list: &Value,
    generator_index: usize,
    template: &Value,
    set_name: &str,
    set_namespace: Option<&str>,
    applications: &mut Vec<Application>,
    issues: &mut Vec<ExpansionIssue>,
    subject: &str,
) {
    let Some(list_object) = list.as_object() else {
        issues.push(ExpansionIssue {
            subject: subject.to_owned(),
            message: format!("spec.generators[{generator_index}].list must be an object"),
        });
        return;
    };
    let Some(elements) = list_object.get("elements").and_then(Value::as_array) else {
        issues.push(ExpansionIssue {
            subject: subject.to_owned(),
            message: format!("spec.generators[{generator_index}].list.elements must be an array"),
        });
        return;
    };
    for (element_index, element) in elements.iter().enumerate() {
        let Some(element_object) = element.as_object() else {
            issues.push(ExpansionIssue {
                subject: subject.to_owned(),
                message: format!(
                    "spec.generators[{generator_index}].list.elements[{element_index}] must be an object"
                ),
            });
            continue;
        };
        let mut rendered = substitute_template(template, element_object);
        if contains_template_syntax(&rendered) {
            issues.push(ExpansionIssue {
                subject: subject.to_owned(),
                message: format!(
                    "spec.generators[{generator_index}].list.elements[{element_index}] leaves an unresolved template expression in the rendered Application"
                ),
            });
            continue;
        }
        let Some(rendered_object) = rendered.as_object_mut() else {
            issues.push(ExpansionIssue {
                subject: subject.to_owned(),
                message: format!(
                    "spec.generators[{generator_index}].list.elements[{element_index}] rendered a non-object template"
                ),
            });
            continue;
        };
        rendered_object.insert(
            "apiVersion".to_owned(),
            Value::String("argoproj.io/v1alpha1".to_owned()),
        );
        rendered_object.insert("kind".to_owned(), Value::String("Application".to_owned()));
        if let Some(metadata) = rendered_object
            .get_mut("metadata")
            .and_then(Value::as_object_mut)
        {
            metadata.entry("namespace".to_owned()).or_insert_with(|| {
                set_namespace.map_or(Value::Null, |ns| Value::String(ns.to_owned()))
            });
        }
        if let Some(application) = parse_application(
            &rendered,
            ApplicationOrigin::ApplicationSet {
                set: set_name.to_owned(),
            },
        ) {
            applications.push(application);
        } else {
            issues.push(ExpansionIssue {
                subject: subject.to_owned(),
                message: format!(
                    "spec.generators[{generator_index}].list.elements[{element_index}] rendered an Application without metadata.name, spec or project"
                ),
            });
        }
    }
}

fn contains_template_syntax(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains("{{"),
        Value::Array(items) => items.iter().any(contains_template_syntax),
        Value::Object(map) => map.values().any(contains_template_syntax),
        _ => false,
    }
}

fn substitute_template(value: &Value, element: &Map<String, Value>) -> Value {
    match value {
        Value::String(text) => Value::String(substitute_placeholders(text, element)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| substitute_template(item, element))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), substitute_template(item, element)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn substitute_placeholders(input: &str, element: &Map<String, Value>) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("{{") {
        output.push_str(&rest[..start]);
        let after_start = &rest[start + 2..];
        let Some(end) = after_start.find("}}") else {
            output.push_str(&rest[start..]);
            return output;
        };
        let expression = after_start[..end].trim();
        let key = expression.strip_prefix('.').filter(|key| {
            !key.is_empty()
                && !key
                    .chars()
                    .any(|character| character.is_whitespace() || character == '|')
        });
        if let Some(value) = key.and_then(|key| element.get(key)) {
            match value {
                Value::String(text) => output.push_str(text),
                other => output.push_str(&other.to_string()),
            }
        } else {
            output.push_str(&rest[start..start + end + 4]);
        }
        rest = &after_start[end + 2..];
    }
    output.push_str(rest);
    output
}

fn parse_application(doc: &Value, origin: ApplicationOrigin) -> Option<Application> {
    let name = doc
        .pointer("/metadata/name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())?
        .to_owned();
    let spec = doc.get("spec").and_then(Value::as_object);
    let project = spec
        .and_then(|spec| spec.get("project"))
        .and_then(Value::as_str)
        .filter(|project| !project.is_empty())
        .unwrap_or("default")
        .to_owned();
    let destination = spec
        .and_then(|spec| spec.get("destination"))
        .and_then(parse_destination);
    let mut sources = Vec::new();
    if let Some(source) = spec
        .and_then(|spec| spec.get("source"))
        .and_then(Value::as_object)
    {
        sources.push(source.clone());
    }
    if let Some(entries) = spec
        .and_then(|spec| spec.get("sources"))
        .and_then(Value::as_array)
    {
        sources.extend(entries.iter().filter_map(Value::as_object).cloned());
    }
    let source_repos = sources
        .iter()
        .filter_map(|source| source.get("repoURL").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    let source_paths = sources
        .iter()
        .filter_map(|source| source.get("path").and_then(Value::as_str))
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect();
    let sync_policy = spec.and_then(|spec| spec.get("syncPolicy")).cloned();
    Some(Application {
        name,
        project,
        destination,
        source_repos,
        source_paths,
        sync_policy,
        origin,
    })
}

fn concrete_namespace(namespace: &str) -> bool {
    !namespace.is_empty()
        && namespace != "*"
        && !namespace.starts_with('!')
        && !namespace
            .chars()
            .any(|character| matches!(character, '*' | '?' | '[' | ']' | '\\'))
}

fn is_deny_pattern(pattern: &str) -> bool {
    pattern.starts_with('!')
}

fn normalize_git_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut repo = trimmed.to_lowercase();
    if is_ssh_url(&repo) && !repo.starts_with("ssh://") {
        if let Some(index) = repo.find(':') {
            repo.replace_range(index..=index, "/");
        }
        repo = format!("ssh://{repo}");
    }
    if let Some(stripped) = repo.strip_suffix(".git") {
        repo = stripped.to_owned();
    }
    repo.strip_prefix("ssh://").unwrap_or(&repo).to_owned()
}

fn is_ssh_url(repo: &str) -> bool {
    let candidate = repo.strip_prefix("ssh://").unwrap_or(repo);
    let Some((user, host)) = candidate.rsplit_once('@') else {
        return false;
    };
    !host.is_empty() && !user.contains('/') && !user.contains(':')
}

fn glob_filepath_matches(pattern: &str, text: &str) -> bool {
    glob_match_raw(pattern, text, &['/'], false).unwrap_or(false)
}

fn glob_match_argo(pattern: &str, text: &str, allow_negation: bool, separators: &[char]) -> bool {
    if allow_negation && is_deny_pattern(pattern) {
        return glob_match_raw(&pattern[1..], text, separators, true)
            .is_none_or(|matched| !matched);
    }
    if pattern == "*" {
        return true;
    }
    glob_match_raw(pattern, text, separators, true).unwrap_or(false)
}

fn glob_match_raw(
    pattern: &str,
    text: &str,
    separators: &[char],
    bang_class_negation: bool,
) -> Option<bool> {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    GlobMatcher {
        pattern: &pattern,
        text: &text,
        separators,
        bang_class_negation,
        memo: BTreeMap::new(),
    }
    .matches()
}

#[derive(Debug)]
struct GlobMatcher<'a> {
    pattern: &'a [char],
    text: &'a [char],
    separators: &'a [char],
    bang_class_negation: bool,
    memo: BTreeMap<(usize, usize), Option<bool>>,
}

impl GlobMatcher<'_> {
    fn matches(mut self) -> Option<bool> {
        self.match_at(0, 0)
    }

    fn match_star(&mut self, pattern_index: usize, text_index: usize) -> Option<bool> {
        let mut next_pattern_index = pattern_index + 1;
        while self.pattern.get(next_pattern_index) == Some(&'*') {
            next_pattern_index += 1;
        }
        let mut next_text_index = text_index;
        loop {
            if self.match_at(next_pattern_index, next_text_index)? {
                return Some(true);
            }
            if next_text_index >= self.text.len()
                || self.separators.contains(&self.text[next_text_index])
            {
                return Some(false);
            }
            next_text_index += 1;
        }
    }

    fn match_at(&mut self, pattern_index: usize, text_index: usize) -> Option<bool> {
        if let Some(cached) = self.memo.get(&(pattern_index, text_index)) {
            return *cached;
        }
        let result = if pattern_index == self.pattern.len() {
            Some(text_index == self.text.len())
        } else {
            match self.pattern[pattern_index] {
                '*' => self.match_star(pattern_index, text_index),
                '?' => {
                    if text_index < self.text.len()
                        && !self.separators.contains(&self.text[text_index])
                    {
                        self.match_at(pattern_index + 1, text_index + 1)
                    } else {
                        Some(false)
                    }
                }
                '\\' => {
                    let literal = *self.pattern.get(pattern_index + 1)?;
                    if text_index < self.text.len() && self.text[text_index] == literal {
                        self.match_at(pattern_index + 2, text_index + 1)
                    } else {
                        Some(false)
                    }
                }
                '[' => {
                    if text_index >= self.text.len()
                        || self.separators.contains(&self.text[text_index])
                    {
                        Some(false)
                    } else {
                        let (class_matches, next_pattern_index) = parse_character_class(
                            self.pattern,
                            pattern_index,
                            self.text[text_index],
                            self.bang_class_negation,
                        )?;
                        if class_matches {
                            self.match_at(next_pattern_index, text_index + 1)
                        } else {
                            Some(false)
                        }
                    }
                }
                literal => {
                    if text_index < self.text.len() && self.text[text_index] == literal {
                        self.match_at(pattern_index + 1, text_index + 1)
                    } else {
                        Some(false)
                    }
                }
            }
        };
        self.memo.insert((pattern_index, text_index), result);
        result
    }
}

fn parse_character_class(
    pattern: &[char],
    start: usize,
    character: char,
    bang_class_negation: bool,
) -> Option<(bool, usize)> {
    let mut index = start + 1;
    let mut negated = false;
    let negated_prefix = pattern.get(index).copied();
    if negated_prefix == Some('^') || (bang_class_negation && negated_prefix == Some('!')) {
        negated = true;
        index += 1;
    }
    let mut matched = false;
    let mut closed = false;
    let mut first = true;
    while index < pattern.len() {
        if pattern[index] == ']' && !first {
            closed = true;
            index += 1;
            break;
        }
        first = false;
        let (start_character, next_index) = parse_class_character(pattern, index)?;
        index = next_index;
        if pattern.get(index) == Some(&'-')
            && pattern.get(index + 1).is_some_and(|next| *next != ']')
        {
            let (end_character, end_index) = parse_class_character(pattern, index + 1)?;
            if start_character <= character && character <= end_character {
                matched = true;
            }
            index = end_index;
        } else if character == start_character {
            matched = true;
        }
    }
    if !closed {
        return None;
    }
    Some((if negated { !matched } else { matched }, index))
}

fn parse_class_character(pattern: &[char], index: usize) -> Option<(char, usize)> {
    let character = *pattern.get(index)?;
    if character == '\\' {
        Some((*pattern.get(index + 1)?, index + 2))
    } else {
        Some((character, index + 1))
    }
}

/// Evaluates namespace declaration requirements for selected Applications,
/// their referenced projects (or all rendered projects in an unfiltered run),
/// rendered Namespace objects from production sources, and the explicit
/// `kube-system` exemption.
pub(crate) fn evaluate_namespace_declarations(
    selected_apps: &[&Application],
    projects: &BTreeMap<String, Project>,
    declared: &BTreeSet<String>,
    include_all_projects: bool,
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) {
    for application in selected_apps {
        let Some(namespace) = application
            .destination
            .as_ref()
            .and_then(Destination::declaration_namespace)
        else {
            continue;
        };
        *checks += 1;
        if !is_namespace_declared(namespace, declared) {
            findings.push(policy_finding(
                "namespace-declared",
                format!("app {}", application.name),
                format!(
                    "Application/{} destination namespace {namespace:?} is not declared in rendered Namespace objects and is not an explicit exemption ({})",
                    application.name,
                    EXEMPT_NAMESPACES.join(", ")
                ),
            ));
        }
    }

    let project_names: BTreeSet<&str> = if include_all_projects {
        projects.keys().map(String::as_str).collect()
    } else {
        selected_apps
            .iter()
            .map(|application| application.project.as_str())
            .collect()
    };
    for project_name in project_names {
        let Some(project) = projects.get(project_name) else {
            continue;
        };
        let mut seen = BTreeSet::new();
        for destination in &project.destinations {
            let Some(namespace) = destination.declaration_namespace() else {
                continue;
            };
            if !seen.insert(namespace) {
                continue;
            }
            *checks += 1;
            if !is_namespace_declared(namespace, declared) {
                findings.push(policy_finding(
                    "namespace-declared",
                    format!("project {}", project.name),
                    format!(
                        "AppProject/{} destination namespace {namespace:?} is not declared in rendered Namespace objects and is not an explicit exemption ({})",
                        project.name,
                        EXEMPT_NAMESPACES.join(", ")
                    ),
                ));
            }
        }
    }
}

fn is_namespace_declared(namespace: &str, declared: &BTreeSet<String>) -> bool {
    declared.contains(namespace) || EXEMPT_NAMESPACES.contains(&namespace)
}

/// Evaluates `AppProject` admission and namespace declaration for the root
/// `Application/apps`, including its rendered output.
pub(crate) fn evaluate_root_admission(
    root_app: &Application,
    root_docs: &[Value],
    projects: &BTreeMap<String, Project>,
    declared: &BTreeSet<String>,
    scope: &ScopeResolver,
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) {
    *checks += 1;
    if let Some(namespace) = root_app
        .destination
        .as_ref()
        .and_then(Destination::declaration_namespace)
    {
        *checks += 1;
        if !is_namespace_declared(namespace, declared) {
            findings.push(policy_finding(
                "namespace-declared",
                "root Application/apps",
                format!(
                    "Application/apps destination namespace {namespace:?} is not declared in rendered Namespace objects and is not an explicit exemption ({})",
                    EXEMPT_NAMESPACES.join(", ")
                ),
            ));
        }
    }
    let Some(project) = projects.get(&root_app.project) else {
        findings.push(policy_finding(
            "project-exists",
            "root Application/apps",
            format!(
                "Application/apps references AppProject/{} which is not rendered by the apps chart or argo-cd/overlays/production",
                root_app.project
            ),
        ));
        return;
    };
    if let Some(destination) = &root_app.destination
        && !project.allows_destination(destination)
    {
        findings.push(policy_finding(
            "project-destination",
            "root Application/apps",
            format!(
                "Application/apps {} is not allowed by AppProject/{} destinations",
                destination.describe(),
                project.name
            ),
        ));
    }
    for repo_url in &root_app.source_repos {
        if !project.allows_repo(repo_url) {
            findings.push(policy_finding(
                "project-source-repo",
                "root Application/apps",
                format!(
                    "Application/apps source repo {repo_url:?} is not allowed by AppProject/{} sourceRepos",
                    project.name
                ),
            ));
        }
    }
    for document in root_docs {
        *checks += 1;
        evaluate_resource_against_project(
            "root Application/apps".to_owned(),
            "Application/apps default output",
            document,
            project,
            scope,
            findings,
        );
    }
}

/// Evaluates `AppProject` admission for selected Applications and their
/// rendered profile documents.
pub(crate) fn evaluate_project_admission(
    selected_apps: &[&Application],
    projects: &BTreeMap<String, Project>,
    profile_docs: &BTreeMap<String, Vec<(Profile, &Value)>>,
    scope: &ScopeResolver,
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) {
    for application in selected_apps {
        *checks += 1;
        let Some(project) = projects.get(&application.project) else {
            findings.push(policy_finding(
                "project-exists",
                format!("app {}", application.name),
                format!(
                    "Application/{} references AppProject/{} which is not rendered by the apps chart or argo-cd/overlays/production",
                    application.name, application.project
                ),
            ));
            continue;
        };
        if let Some(destination) = &application.destination
            && !project.allows_destination(destination)
        {
            findings.push(policy_finding(
                "project-destination",
                format!("app {}", application.name),
                format!(
                    "Application/{} {} is not allowed by AppProject/{} destinations",
                    application.name,
                    destination.describe(),
                    project.name
                ),
            ));
        }
        for repo_url in &application.source_repos {
            if !project.allows_repo(repo_url) {
                findings.push(policy_finding(
                    "project-source-repo",
                    format!("app {}", application.name),
                    format!(
                        "Application/{} source repo {repo_url:?} is not allowed by AppProject/{} sourceRepos",
                        application.name, project.name
                    ),
                ));
            }
        }
        let Some(documents) = profile_docs.get(&application.name) else {
            continue;
        };
        for (profile, document) in documents {
            *checks += 1;
            evaluate_rendered_resource(application, *profile, document, project, scope, findings);
        }
    }
}

fn evaluate_rendered_resource(
    application: &Application,
    profile: Profile,
    document: &Value,
    project: &Project,
    scope: &ScopeResolver,
    findings: &mut Vec<Finding>,
) {
    evaluate_resource_against_project(
        format!("app {} ({})", application.name, profile.as_str()),
        &format!("Application/{} {profile}", application.name),
        document,
        project,
        scope,
        findings,
    );
}

fn evaluate_resource_against_project(
    subject: String,
    context: &str,
    document: &Value,
    project: &Project,
    scope: &ScopeResolver,
    findings: &mut Vec<Finding>,
) {
    let api_version = document
        .get("apiVersion")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let kind = document
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let name = document
        .pointer("/metadata/name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let group = api_version
        .split_once('/')
        .map_or("", |(group, _version)| group);
    let Some(resource_scope) = scope.resolve(group, kind) else {
        findings.push(policy_finding(
            "custom-resource-scope",
            subject,
            format!(
                "{context} {api_version} {kind}/{name}: unknown scope for custom resource group {group:?} (no CRD or known scope entry; fail closed)"
            ),
        ));
        return;
    };
    if !project.allows_resource(resource_scope, group, kind, name) {
        let namespace = document
            .pointer("/metadata/namespace")
            .and_then(Value::as_str)
            .filter(|namespace| !namespace.is_empty());
        let location = namespace.map_or_else(
            || format!("{kind}/{name}"),
            |namespace| format!("{namespace}/{kind}/{name}"),
        );
        findings.push(policy_finding(
            "project-resource",
            subject,
            format!(
                "{context} {api_version} {location} is not allowed by AppProject/{} ({})",
                project.name,
                project.denial_reason(resource_scope, group, kind, name)
            ),
        ));
    }
}

/// Evaluates root App-of-Apps policies and the general `syncPolicy`
/// wholesale-replacement guard for Applications rendered by the `apps` chart.
pub(crate) fn evaluate_root_and_sync_policies(
    root_app: Option<&Application>,
    argo_cd_app: Option<&Application>,
    apps_chart_applications: &[Application],
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) {
    *checks += 1;
    match root_app {
        None => findings.push(policy_finding(
            "root-apps-sync-options",
            "root Application/apps",
            "Application/apps is not rendered by argo-cd/overlays/production",
        )),
        Some(application) => {
            let options = sync_options(application.sync_policy.as_ref());
            let missing: Vec<&str> = ["ServerSideApply=true", "ServerSideDiff=true"]
                .into_iter()
                .filter(|required| !options.contains(required))
                .collect();
            if !missing.is_empty() {
                findings.push(policy_finding(
                    "root-apps-sync-options",
                    "root Application/apps",
                    format!(
                        "Application/apps syncPolicy.syncOptions is missing required option(s): {}",
                        missing.join(", ")
                    ),
                ));
            }
        }
    }

    *checks += 1;
    match argo_cd_app {
        None => findings.push(policy_finding(
            "root-argocd-sync-policy",
            "app argo-cd",
            "Application/argo-cd is not rendered by the apps chart",
        )),
        Some(application) => {
            let mut violations = Vec::new();
            let options = sync_options(application.sync_policy.as_ref());
            for required in [
                "ApplyOutOfSyncOnly=true",
                "ServerSideApply=true",
                "ClientSideApplyMigration=false",
            ] {
                if !options.contains(&required) {
                    violations.push(format!("syncOptions {required:?}"));
                }
            }
            let automated = application
                .sync_policy
                .as_ref()
                .and_then(Value::as_object)
                .and_then(|policy| policy.get("automated"))
                .and_then(Value::as_object);
            match automated {
                None => violations.push("automated block".to_owned()),
                Some(automated) => {
                    if automated.get("prune").and_then(Value::as_bool) != Some(false) {
                        violations.push("automated.prune=false".to_owned());
                    }
                    if automated.get("selfHeal").and_then(Value::as_bool) != Some(true) {
                        violations.push("automated.selfHeal=true".to_owned());
                    }
                }
            }
            if !violations.is_empty() {
                findings.push(policy_finding(
                    "root-argocd-sync-policy",
                    "app argo-cd",
                    format!(
                        "Application/argo-cd syncPolicy does not satisfy the root app contract: {}",
                        violations.join(", ")
                    ),
                ));
            }
        }
    }

    for application in apps_chart_applications {
        *checks += 1;
        let Some(policy) = application.sync_policy.as_ref() else {
            continue;
        };
        if policy.is_null() {
            continue;
        }
        let automated_valid = policy
            .as_object()
            .and_then(|policy| policy.get("automated"))
            .and_then(Value::as_object)
            .is_some();
        if !automated_valid {
            findings.push(policy_finding(
                "sync-policy-automated",
                format!("app {}", application.name),
                format!(
                    "Application/{} sets spec.syncPolicy without a valid spec.syncPolicy.automated object; Argo CD replaces the entire syncPolicy, losing automated sync",
                    application.name
                ),
            ));
        }
    }
}

pub(crate) fn sync_options(sync_policy: Option<&Value>) -> Vec<&str> {
    sync_policy
        .and_then(Value::as_object)
        .and_then(|policy| policy.get("syncOptions"))
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |options| {
            options.iter().filter_map(Value::as_str).collect()
        })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use serde_json::json;

    use super::{
        Application, ApplicationOrigin, Destination, Project, evaluate_namespace_declarations,
        evaluate_project_admission, evaluate_root_admission, evaluate_root_and_sync_policies,
        extract_applications, find_direct_application, parse_projects,
    };
    use crate::policies::scope::{ResourceScope, ScopeResolver};
    use crate::render::Profile;
    use crate::report::Finding;

    fn project(name: &str, spec: &serde_json::Value) -> serde_json::Value {
        let mut spec = spec.clone();
        if let Some(destinations) = spec
            .get_mut("destinations")
            .and_then(serde_json::Value::as_array_mut)
        {
            for destination in destinations {
                if let Some(object) = destination.as_object_mut()
                    && !object.contains_key("server")
                    && !object.contains_key("name")
                {
                    object.insert("name".to_owned(), json!("in-cluster"));
                }
            }
        }
        json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "AppProject",
            "metadata": {"name": name, "namespace": "argocd"},
            "spec": spec
        })
    }

    fn application(name: &str, project: &str, namespace: &str, repo: &str) -> serde_json::Value {
        json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "Application",
            "metadata": {"name": name, "namespace": "argocd"},
            "spec": {
                "project": project,
                "destination": {"namespace": namespace, "name": "in-cluster"},
                "source": {"repoURL": repo, "path": name}
            }
        })
    }

    fn destination(namespace: &str) -> Destination {
        Destination {
            namespace: Some(namespace.to_owned()),
            name: Some("in-cluster".to_owned()),
            ..Destination::default()
        }
    }

    fn app(name: &str, project: &str, namespace: &str, repo: &str) -> Application {
        Application {
            name: name.to_owned(),
            project: project.to_owned(),
            destination: Some(destination(namespace)),
            source_repos: vec![repo.to_owned()],
            source_paths: vec![name.to_owned()],
            sync_policy: None,
            origin: ApplicationOrigin::Direct,
        }
    }

    fn base_projects() -> BTreeMap<String, Project> {
        parse_projects(&[
            project(
                "proj",
                &json!({
                    "sourceRepos": ["https://github.com/mkroman/k8s"],
                    "destinations": [{"namespace": "app-ns"}],
                    "clusterResourceWhitelist": [],
                    "namespaceResourceBlacklist": [
                        {"group": "networking.k8s.io", "kind": "NetworkPolicy"}
                    ]
                }),
            ),
            project(
                "cluster-proj",
                &json!({
                    "sourceRepos": ["*"],
                    "destinations": [{"namespace": "*"}],
                    "clusterResourceWhitelist": [
                        {"group": "apiextensions.k8s.io", "kind": "CustomResourceDefinition"},
                        {"group": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": "allowed"}
                    ]
                }),
            ),
        ])
    }

    fn document(api_version: &str, kind: &str, namespace: &str, name: &str) -> serde_json::Value {
        json!({
            "apiVersion": api_version,
            "kind": kind,
            "metadata": {"name": name, "namespace": namespace}
        })
    }

    fn evaluate_admission_docs(
        projects: &BTreeMap<String, Project>,
        application: &Application,
        documents: &[(Profile, serde_json::Value)],
    ) -> (usize, Vec<Finding>) {
        let refs: BTreeMap<String, Vec<(Profile, &serde_json::Value)>> = BTreeMap::from([(
            application.name.clone(),
            documents
                .iter()
                .map(|(profile, document)| (*profile, document))
                .collect(),
        )]);
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_project_admission(
            &[application],
            projects,
            &refs,
            &ScopeResolver::new(),
            &mut checks,
            &mut findings,
        );
        (checks, findings)
    }

    fn evaluate_namespace_docs(
        projects: &BTreeMap<String, Project>,
        application: &Application,
        declared: &BTreeSet<String>,
    ) -> (usize, Vec<Finding>) {
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_namespace_declarations(
            &[application],
            projects,
            declared,
            false,
            &mut checks,
            &mut findings,
        );
        (checks, findings)
    }

    fn project_spec_with_base(project_spec: &serde_json::Value) -> serde_json::Value {
        let mut spec = json!({
            "sourceRepos": ["*"],
            "destinations": [{"namespace": "app-ns"}]
        });
        if let (Some(target), Some(extra)) = (spec.as_object_mut(), project_spec.as_object()) {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
        spec
    }

    fn cluster_resource_allowed(project_spec: &serde_json::Value) -> bool {
        let spec = project_spec_with_base(project_spec);
        let projects = parse_projects(&[project("proj", &spec)]);
        let demo = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
        let role = document("rbac.authorization.k8s.io/v1", "ClusterRole", "", "demo");
        let (_, findings) = evaluate_admission_docs(&projects, &demo, &[(Profile::Prod, role)]);
        findings.is_empty()
    }

    fn namespaced_resource_allowed(project_spec: &serde_json::Value) -> bool {
        let spec = project_spec_with_base(project_spec);
        let projects = parse_projects(&[project("proj", &spec)]);
        let demo = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
        let config = document("v1", "ConfigMap", "app-ns", "demo");
        let (_, findings) = evaluate_admission_docs(&projects, &demo, &[(Profile::Prod, config)]);
        findings.is_empty()
    }

    #[test]
    fn expands_rendered_application_set_list_generators() {
        let docs = vec![json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "ApplicationSet",
            "metadata": {"name": "shared", "namespace": "argocd"},
            "spec": {
                "generators": [{"list": {"elements": [
                    {"name": "one", "project": "proj", "namespace": "one-ns", "valueFile": "values-one.yaml"},
                    {"name": "two", "project": "other", "namespace": "two-ns", "valueFile": "values-two.yaml"}
                ]}}],
                "template": {
                    "metadata": {"name": "{{ .name }}"},
                    "spec": {
                        "project": "{{ .project }}",
                        "destination": {"namespace": "{{ .namespace }}"},
                        "source": {
                            "repoURL": "https://github.com/mkroman/k8s",
                            "path": "shared",
                            "helm": {"valueFiles": ["{{ .valueFile }}"]}
                        }
                    }
                }
            }
        })];
        let (applications, issues) = extract_applications(&docs);
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(
            applications
                .iter()
                .map(|application| application.name.as_str())
                .collect::<Vec<_>>(),
            vec!["one", "two"]
        );
        assert_eq!(
            applications[0]
                .destination
                .as_ref()
                .and_then(|destination| destination.namespace.as_deref()),
            Some("one-ns")
        );
        assert_eq!(applications[0].project, "proj");
        assert_eq!(
            applications[1].source_repos,
            vec!["https://github.com/mkroman/k8s"]
        );
        assert_eq!(
            applications[0].origin,
            ApplicationOrigin::ApplicationSet {
                set: "shared".to_owned()
            }
        );
    }

    #[test]
    fn reports_unsupported_and_malformed_application_sets() {
        let docs = vec![
            json!({
                "apiVersion": "argoproj.io/v1alpha1",
                "kind": "ApplicationSet",
                "metadata": {"name": "unsupported"},
                "spec": {
                    "generators": [{"git": {"repoURL": "https://example.test"}}],
                    "template": {"metadata": {"name": "x"}, "spec": {"project": "proj"}}
                }
            }),
            json!({
                "apiVersion": "argoproj.io/v1alpha1",
                "kind": "ApplicationSet",
                "metadata": {"name": "missing-elements"},
                "spec": {
                    "generators": [{"list": {}}],
                    "template": {"metadata": {"name": "x"}, "spec": {"project": "proj"}}
                }
            }),
            json!({
                "apiVersion": "argoproj.io/v1alpha1",
                "kind": "ApplicationSet",
                "metadata": {"name": "bad-template"},
                "spec": {
                    "generators": [{"list": {"elements": [{"name": "x"}]}}]
                }
            }),
            json!({
                "apiVersion": "argoproj.io/v1alpha1",
                "kind": "ApplicationSet",
                "metadata": {"name": "unresolved"},
                "spec": {
                    "generators": [{"list": {"elements": [{"name": "x"}]}}],
                    "template": {
                        "metadata": {"name": "{{ .name }}"},
                        "spec": {
                            "project": "proj",
                            "destination": {"namespace": "{{ .missing }}"}
                        }
                    }
                }
            }),
        ];
        let (applications, issues) = extract_applications(&docs);
        assert_eq!(applications.len(), 0);
        let messages: Vec<&str> = issues.iter().map(|issue| issue.message.as_str()).collect();
        assert!(
            messages
                .iter()
                .any(|message| message.contains("unsupported generator"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("elements must be an array"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("malformed spec.template"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("unresolved template"))
        );
        assert!(
            issues
                .iter()
                .all(|issue| issue.subject.starts_with("ApplicationSet/"))
        );
    }

    #[test]
    fn reports_missing_project_destination_and_source_repo() {
        let projects = base_projects();
        let mut checks = 0;
        let mut findings = Vec::new();
        let missing_project = app("ghost", "missing", "app-ns", "https://example.test");
        let bad_dest = app(
            "wrong-ns",
            "proj",
            "other-ns",
            "https://github.com/mkroman/k8s",
        );
        let bad_repo = app("wrong-repo", "proj", "app-ns", "https://evil.test");
        let selected = [&missing_project, &bad_dest, &bad_repo];
        evaluate_project_admission(
            &selected,
            &projects,
            &BTreeMap::new(),
            &ScopeResolver::new(),
            &mut checks,
            &mut findings,
        );
        assert_eq!(checks, 3);
        let messages: Vec<&str> = findings
            .iter()
            .map(|finding| finding.message.as_str())
            .collect();
        assert!(
            messages
                .iter()
                .any(|message| message.contains("[project-exists]"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("[project-destination]"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("[project-source-repo]"))
        );
        assert!(findings.iter().all(|finding| finding.stage == "policies"));
    }

    #[test]
    fn enforces_project_resource_whitelist_blacklist_by_scope() {
        let projects = base_projects();
        let demo = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
        let deployment = document("apps/v1", "Deployment", "app-ns", "demo");
        let network_policy = document("networking.k8s.io/v1", "NetworkPolicy", "app-ns", "demo");
        let config_map = document("v1", "ConfigMap", "app-ns", "demo");
        let documents = [
            (Profile::Prod, deployment),
            (Profile::Prod, network_policy),
            (Profile::Kind, config_map),
        ];
        let (checks, findings) = evaluate_admission_docs(&projects, &demo, &documents);
        assert_eq!(checks, 4);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("[project-resource]"));
        assert!(findings[0].message.contains("NetworkPolicy/demo"));
        assert!(findings[0].message.contains("namespaceResourceBlacklist"));
        assert_eq!(findings[0].subject.as_deref(), Some("app demo (prod)"));
    }

    #[test]
    fn cluster_whitelist_requires_present_non_empty_matching_list() {
        assert!(!cluster_resource_allowed(&json!({})));
        assert!(!cluster_resource_allowed(&json!({
            "clusterResourceWhitelist": []
        })));
        assert!(!cluster_resource_allowed(&json!({
            "clusterResourceWhitelist": null
        })));
        assert!(!cluster_resource_allowed(&json!({
            "clusterResourceBlacklist": []
        })));
        assert!(!cluster_resource_allowed(&json!({
            "clusterResourceWhitelist": [
                {"group": "rbac.authorization.k8s.io", "kind": "ClusterRoleBinding"}
            ]
        })));
        assert!(cluster_resource_allowed(&json!({
            "clusterResourceWhitelist": [
                {"group": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": "demo"}
            ]
        })));
        assert!(cluster_resource_allowed(&json!({
            "clusterResourceWhitelist": [
                {"group": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": ""}
            ]
        })));
        assert!(!cluster_resource_allowed(&json!({
            "clusterResourceWhitelist": [
                {"group": "rbac.authorization.k8s.io", "kind": "ClusterRole"}
            ],
            "clusterResourceBlacklist": [
                {"group": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": "demo"}
            ]
        })));
    }

    #[test]
    fn namespaced_whitelist_distinguishes_absent_null_empty_and_names() {
        assert!(namespaced_resource_allowed(&json!({})));
        assert!(namespaced_resource_allowed(&json!({
            "namespaceResourceWhitelist": null
        })));
        assert!(!namespaced_resource_allowed(&json!({
            "namespaceResourceWhitelist": []
        })));
        assert!(namespaced_resource_allowed(&json!({
            "namespaceResourceWhitelist": [{"group": "", "kind": "ConfigMap"}]
        })));
        // Namespaced resource lists are GroupKind matching; name is ignored.
        assert!(namespaced_resource_allowed(&json!({
            "namespaceResourceWhitelist": [
                {"group": "", "kind": "ConfigMap", "name": "only-this-name"}
            ]
        })));
        assert!(!namespaced_resource_allowed(&json!({
            "namespaceResourceBlacklist": [{"group": "", "kind": "ConfigMap"}]
        })));
    }

    #[test]
    fn allows_named_cluster_whitelist_entries_and_cluster_blacklists() {
        let projects = base_projects();
        let cluster_app = app(
            "demo",
            "cluster-proj",
            "any",
            "https://github.com/mkroman/k8s",
        );
        let cluster_role = document("rbac.authorization.k8s.io/v1", "ClusterRole", "", "allowed");
        let (_, findings) =
            evaluate_admission_docs(&projects, &cluster_app, &[(Profile::Kind, cluster_role)]);
        assert!(findings.is_empty(), "{findings:?}");
        let denied_role = document("rbac.authorization.k8s.io/v1", "ClusterRole", "", "denied");
        let (_, findings) =
            evaluate_admission_docs(&projects, &cluster_app, &[(Profile::Kind, denied_role)]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("ClusterRole/denied"));
    }

    #[test]
    fn matches_globs_character_classes_and_negated_source_repos() {
        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*", "!https://github.com/mkroman/private.git"],
                "destinations": [
                    {"namespace": "team-*", "server": "https://*.example.test", "name": "in-cluster"}
                ],
                "namespaceResourceWhitelist": [
                    {"group": "apps", "kind": "Deploy*"},
                    {"group": "", "kind": "Config?ap"}
                ]
            }),
        )]);
        let allowed_app = app("demo", "proj", "team-one", "https://github.com/mkroman/k8s");
        let blocked_app = app(
            "private",
            "proj",
            "team-two",
            "https://github.com/mkroman/private",
        );
        let wrong_ns = app("wrong", "proj", "other", "https://github.com/mkroman/k8s");
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_project_admission(
            &[&allowed_app, &blocked_app, &wrong_ns],
            &projects,
            &BTreeMap::new(),
            &ScopeResolver::new(),
            &mut checks,
            &mut findings,
        );
        let messages: Vec<&str> = findings
            .iter()
            .map(|finding| finding.message.as_str())
            .collect();
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.contains("[project-source-repo]"))
                .count(),
            1
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("[project-destination]")
                    && message.contains("other"))
        );

        let deployment = document("apps/v1", "Deployment", "team-one", "demo");
        let config_map = document("v1", "ConfigMap", "team-one", "demo");
        let (_, findings) = evaluate_admission_docs(
            &projects,
            &allowed_app,
            &[(Profile::Prod, deployment), (Profile::Prod, config_map)],
        );
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn normalizes_git_urls_for_source_repo_matching() {
        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["HTTPS://GitHub.COM/MKROMAN/K8S.git"],
                "destinations": [{"namespace": "app-ns"}]
            }),
        )]);
        let demo = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
        let (checks, findings) = evaluate_admission_docs(&projects, &demo, &[]);
        assert_eq!(checks, 1);
        assert!(findings.is_empty(), "{findings:?}");

        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["git@github.com:mkroman/k8s.git"],
                "destinations": [{"namespace": "app-ns"}]
            }),
        )]);
        let ssh = app("ssh", "proj", "app-ns", "ssh://Git@GitHub.com/MkRoman/K8S");
        let (_, findings) = evaluate_admission_docs(&projects, &ssh, &[]);
        assert!(findings.is_empty(), "{findings:?}");

        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["https://github.com/mkroman/k8s/"],
                "destinations": [{"namespace": "app-ns"}]
            }),
        )]);
        let trailing = app(
            "trailing",
            "proj",
            "app-ns",
            "https://github.com/mkroman/k8s",
        );
        let (_, findings) = evaluate_admission_docs(&projects, &trailing, &[]);
        assert_eq!(findings.len(), 1, "Argo preserves trailing slashes");

        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["https://github.com/mkroman/*"],
                "destinations": [{"namespace": "app-ns"}]
            }),
        )]);
        let nested = app(
            "nested",
            "proj",
            "app-ns",
            "https://github.com/mkroman/nested/repo",
        );
        let (_, findings) = evaluate_admission_docs(&projects, &nested, &[]);
        assert_eq!(findings.len(), 1, "glob must not cross '/'");
    }

    #[test]
    fn normalizes_git_urls_like_argo() {
        assert_eq!(
            super::normalize_git_url(" HTTPS://GitHub.COM/MkRoman/K8S.git "),
            "https://github.com/mkroman/k8s"
        );
        assert_eq!(
            super::normalize_git_url("git@GitHub.com:MkRoman/K8S.git"),
            "git@github.com/mkroman/k8s"
        );
        assert_eq!(
            super::normalize_git_url("ssh://Git@GitHub.com/MkRoman/K8S.git"),
            "git@github.com/mkroman/k8s"
        );
        assert_eq!(
            super::normalize_git_url("git@github.com:mkroman/k8s"),
            "git@github.com/mkroman/k8s"
        );
        assert_eq!(
            super::normalize_git_url("https://github.com/mkroman/k8s/"),
            "https://github.com/mkroman/k8s/"
        );
    }

    #[test]
    fn destination_matching_uses_cluster_fields_and_wildcards() {
        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {"namespace": "team-*", "server": "https://cluster-1.example.test"},
                    {"namespace": "*", "name": "in-cluster"}
                ]
            }),
        )]);
        let matching = Application {
            destination: Some(Destination {
                namespace: Some("team-a".to_owned()),
                server: Some("https://cluster-1.example.test".to_owned()),
                name: None,
            }),
            ..app("match", "proj", "team-a", "https://github.com/mkroman/k8s")
        };
        let wildcard = app("wild", "proj", "*", "https://github.com/mkroman/k8s");
        let wrong_server = Application {
            destination: Some(Destination {
                namespace: Some("team-a".to_owned()),
                server: Some("https://cluster-2.example.test".to_owned()),
                name: None,
            }),
            ..app("server", "proj", "team-a", "https://github.com/mkroman/k8s")
        };
        let wrong_name = Application {
            destination: Some(Destination {
                namespace: Some("other".to_owned()),
                server: None,
                name: Some("other-cluster".to_owned()),
            }),
            ..app("name", "proj", "other", "https://github.com/mkroman/k8s")
        };
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_project_admission(
            &[&matching, &wildcard, &wrong_server, &wrong_name],
            &projects,
            &BTreeMap::new(),
            &ScopeResolver::new(),
            &mut checks,
            &mut findings,
        );
        let messages: Vec<&str> = findings
            .iter()
            .map(|finding| finding.message.as_str())
            .collect();
        assert!(
            messages
                .iter()
                .filter(|message| message.contains("[project-destination]"))
                .count()
                == 2,
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("cluster-2.example.test"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("other-cluster"))
        );
    }

    #[test]
    fn destination_matching_follows_argo_cluster_rules() {
        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {
                        "namespace": "app-ns",
                        "server": "https://good.example.test",
                        "name": "cluster-good"
                    }
                ]
            }),
        )]);
        let project_entry = &projects["proj"];
        let make_destination =
            |namespace: Option<&str>, server: Option<&str>, name: Option<&str>| Destination {
                namespace: namespace.map(str::to_owned),
                server: server.map(str::to_owned),
                name: name.map(str::to_owned),
            };
        assert!(project_entry.allows_destination(&make_destination(
            Some("app-ns"),
            Some("https://good.example.test"),
            Some("other-name")
        )));
        assert!(project_entry.allows_destination(&make_destination(
            Some("app-ns"),
            Some("https://other.example.test"),
            Some("cluster-good")
        )));
        assert!(!project_entry.allows_destination(&make_destination(
            Some("app-ns"),
            Some("https://other.example.test"),
            Some("other-name")
        )));
        assert!(!project_entry.allows_destination(&make_destination(
            None,
            Some("https://good.example.test"),
            None
        )));
        assert!(!project_entry.allows_destination(&make_destination(
            None,
            None,
            Some("cluster-good")
        )));

        let wildcard_namespace = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [{"namespace": "*", "server": "https://good.example.test"}]
            }),
        )]);
        assert!(
            wildcard_namespace["proj"].allows_destination(&make_destination(
                None,
                Some("https://good.example.test"),
                None
            ))
        );

        let wildcard_fields = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {"namespace": "*", "server": "https://*.example.test", "name": "cluster-*"}
                ]
            }),
        )]);
        assert!(
            wildcard_fields["proj"].allows_destination(&make_destination(
                Some("any"),
                Some("https://good.example.test"),
                None
            ))
        );
        assert!(
            wildcard_fields["proj"].allows_destination(&make_destination(
                Some("any"),
                None,
                Some("cluster-a")
            ))
        );
        assert!(
            !wildcard_fields["proj"].allows_destination(&make_destination(
                Some("any"),
                Some("https://other.test"),
                Some("other-cluster")
            ))
        );
    }

    #[test]
    fn destination_denial_patterns_veto_globally() {
        let make_destination =
            |namespace: Option<&str>, server: Option<&str>, name: Option<&str>| Destination {
                namespace: namespace.map(str::to_owned),
                server: server.map(str::to_owned),
                name: name.map(str::to_owned),
            };
        let deny_projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {"namespace": "team-*", "server": "https://*"},
                    {"namespace": "team-*", "server": "!https://blocked.example.test"}
                ]
            }),
        )]);
        let blocked = make_destination(Some("team-a"), Some("https://blocked.example.test"), None);
        let allowed = make_destination(Some("team-a"), Some("https://allowed.example.test"), None);
        assert!(!deny_projects["proj"].allows_destination(&blocked));
        assert!(deny_projects["proj"].allows_destination(&allowed));
        let reversed = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {"namespace": "team-*", "server": "!https://blocked.example.test"},
                    {"namespace": "team-*", "server": "https://*"}
                ]
            }),
        )]);
        assert!(!reversed["proj"].allows_destination(&blocked));
        assert!(reversed["proj"].allows_destination(&allowed));
        let namespace_deny = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {"namespace": "*", "server": "https://good.example.test"},
                    {"namespace": "!forbidden", "server": "https://*"}
                ]
            }),
        )]);
        assert!(
            !namespace_deny["proj"].allows_destination(&make_destination(
                Some("forbidden"),
                Some("https://good.example.test"),
                None
            ))
        );
    }

    #[test]
    fn destination_deny_rules_follow_argo_field_interactions() {
        let make_destination =
            |namespace: Option<&str>, server: Option<&str>, name: Option<&str>| Destination {
                namespace: namespace.map(str::to_owned),
                server: server.map(str::to_owned),
                name: name.map(str::to_owned),
            };
        let deny_name = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {"namespace": "team-*", "server": "https://good.example.test", "name": "!blocked"}
                ]
            }),
        )]);
        assert!(!deny_name["proj"].allows_destination(&make_destination(
            Some("team-a"),
            Some("https://good.example.test"),
            Some("blocked")
        )));
        assert!(deny_name["proj"].allows_destination(&make_destination(
            Some("team-a"),
            Some("https://good.example.test"),
            Some("allowed")
        )));

        let deny_server = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {
                        "namespace": "team-*",
                        "server": "!https://blocked.example.test",
                        "name": "cluster-good"
                    }
                ]
            }),
        )]);
        assert!(!deny_server["proj"].allows_destination(&make_destination(
            Some("team-a"),
            Some("https://blocked.example.test"),
            Some("cluster-good")
        )));

        let namespace_deny_by_name = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {"namespace": "*", "name": "cluster-good"},
                    {"namespace": "!forbidden", "name": "cluster-good"}
                ]
            }),
        )]);
        assert!(
            !namespace_deny_by_name["proj"].allows_destination(&make_destination(
                Some("forbidden"),
                None,
                Some("cluster-good")
            ))
        );

        let nonmatching_namespace = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {"namespace": "team-*", "server": "https://*"},
                    {"namespace": "other", "name": "!blocked"}
                ]
            }),
        )]);
        assert!(
            nonmatching_namespace["proj"].allows_destination(&make_destination(
                Some("team-a"),
                Some("https://good.example.test"),
                Some("blocked")
            ))
        );
    }

    #[test]
    fn wildcard_destination_must_be_explicitly_allowed() {
        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [{"namespace": "team-*", "name": "in-cluster"}]
            }),
        )]);
        let wildcard = app("wild", "proj", "*", "https://github.com/mkroman/k8s");
        let (_, findings) = evaluate_admission_docs(&projects, &wildcard, &[]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("[project-destination]"));

        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [{"namespace": "*", "name": "in-cluster"}]
            }),
        )]);
        let (_, findings) = evaluate_admission_docs(&projects, &wildcard, &[]);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn rejects_unknown_custom_resource_scope() {
        let projects = base_projects();
        let demo = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
        let widget = document("example.test/v1", "Widget", "app-ns", "demo");
        let mut docs: BTreeMap<String, Vec<(Profile, &serde_json::Value)>> = BTreeMap::new();
        docs.insert("demo".to_owned(), vec![(Profile::Kind, &widget)]);
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_project_admission(
            &[&demo],
            &projects,
            &docs,
            &ScopeResolver::new(),
            &mut checks,
            &mut findings,
        );
        assert_eq!(findings.len(), 1);
        assert!(findings[0].message.contains("[custom-resource-scope]"));
        assert!(findings[0].message.contains("Widget/demo"));
        assert!(findings[0].message.contains("example.test"));
    }

    #[test]
    fn enforces_namespace_declarations_and_exemptions() {
        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {"namespace": "declared"},
                    {"namespace": "kube-system"}
                ]
            }),
        )]);
        let selected = app("demo", "proj", "declared", "*");
        let declared = BTreeSet::from(["declared".to_owned()]);
        let (checks, findings) = evaluate_namespace_docs(&projects, &selected, &declared);
        assert_eq!(checks, 3);
        assert!(findings.is_empty(), "{findings:?}");

        let undeclared = app("other", "proj", "undeclared", "*");
        let (_, findings) = evaluate_namespace_docs(&projects, &undeclared, &declared);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("[namespace-declared]"));
        assert_eq!(findings[0].subject.as_deref(), Some("app other"));
        assert!(findings[0].message.contains("Application/other"));

        let project_bad = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {"namespace": "declared"},
                    {"namespace": "missing-project-ns"}
                ]
            }),
        )]);
        let (_, findings) = evaluate_namespace_docs(&project_bad, &selected, &declared);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].subject.as_deref(), Some("project proj"));
        assert!(findings[0].message.contains("AppProject/proj"));
        assert!(findings[0].message.contains("missing-project-ns"));

        let exempt_projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [{"namespace": "kube-system"}]
            }),
        )]);
        let exempt = app("sealed-secrets", "proj", "kube-system", "*");
        let (_, findings) = evaluate_namespace_docs(&exempt_projects, &exempt, &BTreeSet::new());
        assert!(findings.is_empty(), "{findings:?}");

        let cnpg_projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [{"namespace": "cnpg-system"}]
            }),
        )]);
        let cnpg_app = app("cloudnative-pg", "proj", "cnpg-system", "*");
        let cnpg_declared = BTreeSet::from(["cnpg-system".to_owned()]);
        let (_, findings) = evaluate_namespace_docs(&cnpg_projects, &cnpg_app, &cnpg_declared);
        assert!(findings.is_empty(), "{findings:?}");
    }

    fn root_and_argo_apps() -> (Application, Application) {
        let root = Application {
            name: "apps".to_owned(),
            project: "production".to_owned(),
            destination: Some(Destination {
                namespace: Some("argocd".to_owned()),
                server: Some("https://kubernetes.default.svc".to_owned()),
                name: None,
            }),
            source_repos: vec!["https://github.com/mkroman/k8s.git".to_owned()],
            source_paths: vec!["apps".to_owned()],
            sync_policy: Some(json!({
                "automated": {},
                "syncOptions": ["ServerSideApply=true", "ServerSideDiff=true"]
            })),
            origin: ApplicationOrigin::Direct,
        };
        let argo_cd = Application {
            name: "argo-cd".to_owned(),
            project: "production".to_owned(),
            destination: Some(Destination {
                namespace: Some("argocd".to_owned()),
                server: None,
                name: Some("in-cluster".to_owned()),
            }),
            source_repos: vec!["https://github.com/mkroman/k8s".to_owned()],
            source_paths: vec!["argo-cd/overlays/production".to_owned()],
            sync_policy: Some(json!({
                "automated": {"prune": false, "selfHeal": true},
                "syncOptions": [
                    "ApplyOutOfSyncOnly=true",
                    "ServerSideApply=true",
                    "ClientSideApplyMigration=false"
                ]
            })),
            origin: ApplicationOrigin::Direct,
        };
        (root, argo_cd)
    }

    #[test]
    fn enforces_root_app_sync_options_and_argo_cd_sync_policy() {
        let (root, argo_cd) = root_and_argo_apps();
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_root_and_sync_policies(
            Some(&root),
            Some(&argo_cd),
            std::slice::from_ref(&argo_cd),
            &mut checks,
            &mut findings,
        );
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(checks, 3);

        let bad_root = Application {
            sync_policy: Some(json!({"automated": {}, "syncOptions": []})),
            ..root
        };
        let bad_argo = Application {
            sync_policy: Some(json!({
                "automated": {"prune": true, "selfHeal": false},
                "syncOptions": ["ServerSideApply=true"]
            })),
            ..argo_cd
        };
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_root_and_sync_policies(
            Some(&bad_root),
            Some(&bad_argo),
            &[],
            &mut checks,
            &mut findings,
        );
        let messages: Vec<&str> = findings
            .iter()
            .map(|finding| finding.message.as_str())
            .collect();
        for expected in [
            "[root-apps-sync-options]",
            "ServerSideApply=true",
            "ServerSideDiff=true",
            "[root-argocd-sync-policy]",
            "automated.prune=false",
            "automated.selfHeal=true",
            "ApplyOutOfSyncOnly=true",
            "ClientSideApplyMigration=false",
        ] {
            assert!(
                messages.iter().any(|message| message.contains(expected)),
                "missing {expected}: {messages:?}"
            );
        }
    }

    fn evaluate_root(
        root: &Application,
        docs: &[serde_json::Value],
        projects: &BTreeMap<String, Project>,
        declared: &BTreeSet<String>,
    ) -> (usize, Vec<Finding>) {
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_root_admission(
            root,
            docs,
            projects,
            declared,
            &ScopeResolver::new(),
            &mut checks,
            &mut findings,
        );
        (checks, findings)
    }

    #[test]
    fn evaluates_root_app_admission_and_namespace_declaration() {
        let projects = parse_projects(&[project(
            "production",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [
                    {"namespace": "*", "server": "https://kubernetes.default.svc"}
                ],
                "clusterResourceWhitelist": [{"group": "*", "kind": "*"}]
            }),
        )]);
        let (root, _) = root_and_argo_apps();
        let root_docs = vec![json!({
            "apiVersion": "v1",
            "kind": "Namespace",
            "metadata": {"name": "argocd"}
        })];
        let declared = BTreeSet::from(["argocd".to_owned()]);
        let (checks, findings) = evaluate_root(&root, &root_docs, &projects, &declared);
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(checks, 3);

        let (_, findings) = evaluate_root(&root, &root_docs, &BTreeMap::new(), &declared);
        assert!(findings[0].message.contains("[project-exists]"));
        assert_eq!(
            findings[0].subject.as_deref(),
            Some("root Application/apps")
        );

        let mut bad = root.clone();
        bad.destination = Some(Destination {
            namespace: Some("unknown-ns".to_owned()),
            server: Some("https://other.example.test".to_owned()),
            name: None,
        });
        let (_, findings) = evaluate_root(&bad, &root_docs, &projects, &declared);
        let messages: Vec<&str> = findings
            .iter()
            .map(|finding| finding.message.as_str())
            .collect();
        assert!(
            messages
                .iter()
                .any(|message| message.contains("[project-destination]"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("[namespace-declared]"))
        );

        let restricted = parse_projects(&[project(
            "production",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [{"namespace": "*", "server": "https://kubernetes.default.svc"}],
                "clusterResourceWhitelist": []
            }),
        )]);
        let (_, findings) = evaluate_root(&root, &root_docs, &restricted, &declared);
        assert!(findings.iter().any(|finding| {
            finding.message.contains("[project-resource]")
                && finding.message.contains("Namespace/argocd")
                && finding.message.contains("clusterResourceWhitelist")
                && finding.subject.as_deref() == Some("root Application/apps")
        }));
    }

    #[test]
    fn rejects_any_sync_policy_without_valid_automated_block() {
        for policy in [
            json!({"syncOptions": ["ServerSideApply=true"]}),
            json!({"retry": {"limit": 5}}),
            json!({"preserveResourcesOnDeletion": true}),
            json!({"automated": null}),
            json!({"automated": "yes"}),
            json!({}),
        ] {
            let mut candidate = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
            candidate.sync_policy = Some(policy);
            let mut checks = 0;
            let mut findings = Vec::new();
            evaluate_root_and_sync_policies(None, None, &[candidate], &mut checks, &mut findings);
            assert!(
                findings
                    .iter()
                    .any(|finding| finding.message.contains("[sync-policy-automated]")),
                "{findings:?}"
            );
        }
        let mut valid = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
        valid.sync_policy = Some(json!({"automated": {}, "syncOptions": []}));
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_root_and_sync_policies(None, None, &[valid], &mut checks, &mut findings);
        assert!(
            !findings
                .iter()
                .any(|finding| finding.message.contains("[sync-policy-automated]")),
            "{findings:?}"
        );
    }

    #[test]
    fn finds_direct_application_and_ignores_application_sets() {
        let docs = vec![
            application("demo", "proj", "ns", "https://github.com/mkroman/k8s"),
            json!({"apiVersion": "argoproj.io/v1alpha1", "kind": "ApplicationSet", "metadata": {"name": "set"}, "spec": {}}),
        ];
        assert!(find_direct_application(&docs, "demo").is_some());
        assert!(find_direct_application(&docs, "set").is_none());
    }

    #[test]
    fn supports_character_classes_in_patterns() {
        assert!(super::glob_filepath_matches("app-[ab]", "app-a"));
        assert!(super::glob_filepath_matches("app-[a-c]", "app-b"));
        assert!(!super::glob_filepath_matches("app-[ab]", "app-c"));
        assert!(super::glob_filepath_matches("app-[^a]", "app-b"));
        assert!(!super::glob_filepath_matches("app-[^a]", "app-a"));
        assert!(!super::glob_filepath_matches("app-*", "app-a/b"));
        assert!(!super::glob_filepath_matches("!app", "app"));
        assert!(!super::glob_match_argo("app-*", "app-a/b", false, &['/']));
        assert!(super::glob_match_argo("app-*", "app-a/b", false, &[]));
    }

    #[test]
    fn resource_matchers_treat_bang_literally_and_reject_malformed_values() {
        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [{"namespace": "app-ns"}],
                "namespaceResourceWhitelist": [
                    {"group": "!apps", "kind": "ConfigMap"}
                ]
            }),
        )]);
        let project_entry = &projects["proj"];
        assert!(!project_entry.allows_resource(ResourceScope::Namespaced, "", "ConfigMap", "demo"));
        assert!(project_entry.allows_resource(
            ResourceScope::Namespaced,
            "!apps",
            "ConfigMap",
            "demo"
        ));

        let malformed = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [{"namespace": "app-ns"}],
                "namespaceResourceWhitelist": "apps",
                "clusterResourceBlacklist": {"group": "", "kind": "Namespace"}
            }),
        )]);
        let project_entry = &malformed["proj"];
        assert_eq!(project_entry.malformed_matchers().len(), 2);
        assert!(!project_entry.allows_resource(ResourceScope::Namespaced, "", "ConfigMap", "demo"));
        let demo = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
        let config = document("v1", "ConfigMap", "app-ns", "demo");
        let (_, findings) = evaluate_admission_docs(&malformed, &demo, &[(Profile::Prod, config)]);
        assert!(findings.iter().any(|finding| {
            finding.message.contains("[project-resource]")
                && finding.message.contains("namespaceResourceWhitelist")
        }));

        for malformed_field in [
            json!([{"group": "", "kind": "ConfigMap"}, "not-an-object"]),
            json!([{"group": 7, "kind": "ConfigMap"}]),
            json!([{"group": "", "kind": "ConfigMap", "name": 7}]),
        ] {
            let parsed = parse_projects(&[project(
                "proj",
                &json!({
                    "sourceRepos": ["*"],
                    "destinations": [{"namespace": "app-ns"}],
                    "namespaceResourceWhitelist": malformed_field
                }),
            )]);
            let project_entry = &parsed["proj"];
            assert_eq!(
                project_entry.malformed_matchers().len(),
                1,
                "{malformed_field}"
            );
            assert!(!project_entry.allows_resource(
                ResourceScope::Namespaced,
                "",
                "ConfigMap",
                "demo"
            ));
        }
    }

    #[test]
    fn denial_reason_reports_cluster_whitelist_for_blacklist_only_project() {
        let projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [{"namespace": "app-ns"}],
                "clusterResourceBlacklist": [
                    {"group": "rbac.authorization.k8s.io", "kind": "ClusterRole"}
                ]
            }),
        )]);
        let demo = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
        let role = document("rbac.authorization.k8s.io/v1", "ClusterRole", "", "demo");
        let (_, findings) = evaluate_admission_docs(&projects, &demo, &[(Profile::Prod, role)]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("clusterResourceWhitelist"));
        assert!(!findings[0].message.contains("clusterResourceBlacklist"));
    }

    #[test]
    fn missing_project_defaults_to_default_and_requires_a_rendered_project() {
        let docs = vec![json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "Application",
            "metadata": {"name": "demo"},
            "spec": {
                "destination": {"namespace": "app-ns"},
                "source": {"repoURL": "https://github.com/mkroman/k8s", "path": "demo"}
            }
        })];
        let (applications, issues) = extract_applications(&docs);
        assert_eq!(issues.len(), 0);
        assert_eq!(applications[0].project, "default");
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_project_admission(
            &[&applications[0]],
            &base_projects(),
            &BTreeMap::new(),
            &ScopeResolver::new(),
            &mut checks,
            &mut findings,
        );
        assert!(
            findings.iter().any(|finding| {
                finding.message.contains("[project-exists]")
                    && finding.message.contains("AppProject/default")
            }),
            "{findings:?}"
        );
    }
}
