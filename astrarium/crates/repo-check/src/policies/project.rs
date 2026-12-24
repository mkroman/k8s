//! `AppProject` admission, namespace declarations and root/sync policies.
//!
//! Projects are built from the rendered `AppProject` manifests of the `apps`
//! chart and the `argo-cd/overlays/production` overlay, so chart defaults
//! materialized by the templates (empty cluster whitelists, default namespace
//! blacklists, and so on) are evaluated directly. Applications come from the
//! rendered `apps` chart, including list generators of rendered
//! `ApplicationSet` templates expanded using their element values.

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
/// `Namespace` objects (`apps`, `argo-cd/overlays/production`, or an
/// application's own manifests such as `cnpg-system`).
const EXEMPT_NAMESPACES: &[&str] = &["kube-system"];

/// One `AppProject` resource matcher entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResourceMatcher {
    group: String,
    kind: String,
    name: Option<String>,
}

impl ResourceMatcher {
    fn matches(&self, group: &str, kind: &str, name: &str) -> bool {
        (self.group == "*" || self.group == group)
            && (self.kind == "*" || self.kind == kind)
            && self
                .name
                .as_deref()
                .is_none_or(|expected| expected == "*" || expected == name)
    }
}

/// One `AppProject` destination namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectDestination {
    namespace: Option<String>,
}

/// A rendered `AppProject`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Project {
    pub(crate) name: String,
    source_repos: Vec<String>,
    destinations: Vec<ProjectDestination>,
    cluster_whitelist: Option<Vec<ResourceMatcher>>,
    cluster_blacklist: Option<Vec<ResourceMatcher>>,
    namespace_whitelist: Option<Vec<ResourceMatcher>>,
    namespace_blacklist: Option<Vec<ResourceMatcher>>,
}

impl Project {
    pub(crate) fn allows_destination(&self, namespace: &str) -> bool {
        self.destinations.iter().any(|destination| {
            destination
                .namespace
                .as_deref()
                .is_some_and(|allowed| allowed == "*" || allowed == namespace)
        })
    }

    pub(crate) fn allows_repo(&self, repo_url: &str) -> bool {
        self.source_repos
            .iter()
            .any(|allowed| allowed == "*" || allowed == repo_url)
    }

    pub(crate) fn allows_resource(
        &self,
        scope: ResourceScope,
        group: &str,
        kind: &str,
        name: &str,
    ) -> bool {
        let (whitelist, blacklist) = match scope {
            ResourceScope::Cluster => (&self.cluster_whitelist, &self.cluster_blacklist),
            ResourceScope::Namespaced => (&self.namespace_whitelist, &self.namespace_blacklist),
        };
        let whitelisted = whitelist
            .as_ref()
            .is_none_or(|entries| entries.iter().any(|entry| entry.matches(group, kind, name)));
        let blacklisted = blacklist
            .as_ref()
            .is_some_and(|entries| entries.iter().any(|entry| entry.matches(group, kind, name)));
        whitelisted && !blacklisted
    }

    const fn rules_name(&self, scope: ResourceScope) -> &'static str {
        match scope {
            ResourceScope::Cluster => {
                if self.cluster_whitelist.is_some() {
                    "clusterResourceWhitelist"
                } else if self.cluster_blacklist.is_some() {
                    "clusterResourceBlacklist"
                } else {
                    "cluster resource rules"
                }
            }
            ResourceScope::Namespaced => {
                if self.namespace_whitelist.is_some() {
                    "namespaceResourceWhitelist"
                } else if self.namespace_blacklist.is_some() {
                    "namespaceResourceBlacklist"
                } else {
                    "namespace resource rules"
                }
            }
        }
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
    pub(crate) destination: Option<String>,
    pub(crate) source_repos: Vec<String>,
    pub(crate) source_path: Option<String>,
    pub(crate) sync_policy: Option<Value>,
    pub(crate) origin: ApplicationOrigin,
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
            entries
                .iter()
                .filter_map(|entry| entry.as_object())
                .map(|entry| ProjectDestination {
                    namespace: entry
                        .get("namespace")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
                .collect()
        });
    Some(Project {
        name,
        source_repos,
        destinations,
        cluster_whitelist: parse_matchers(spec, "clusterResourceWhitelist"),
        cluster_blacklist: parse_matchers(spec, "clusterResourceBlacklist"),
        namespace_whitelist: parse_matchers(spec, "namespaceResourceWhitelist"),
        namespace_blacklist: parse_matchers(spec, "namespaceResourceBlacklist"),
    })
}

fn parse_matchers(spec: Option<&Map<String, Value>>, field: &str) -> Option<Vec<ResourceMatcher>> {
    let spec = spec?;
    let value = spec.get(field)?;
    let Some(entries) = value.as_array() else {
        return Some(Vec::new());
    };
    Some(
        entries
            .iter()
            .filter_map(Value::as_object)
            .map(|entry| ResourceMatcher {
                group: entry
                    .get("group")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                kind: entry
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                name: entry.get("name").and_then(Value::as_str).map(str::to_owned),
            })
            .collect(),
    )
}

/// Extracts direct Applications and expands rendered `ApplicationSet` list
/// generators into Applications.
pub(crate) fn extract_applications(docs: &[Value]) -> Vec<Application> {
    let mut applications = Vec::new();
    for doc in docs {
        match doc.get("kind").and_then(Value::as_str) {
            Some("Application") => {
                if let Some(application) = parse_application(doc, ApplicationOrigin::Direct) {
                    applications.push(application);
                }
            }
            Some("ApplicationSet") => {
                expand_application_set(doc, &mut applications);
            }
            _ => {}
        }
    }
    applications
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

fn expand_application_set(doc: &Value, applications: &mut Vec<Application>) {
    let Some(set_name) = doc.pointer("/metadata/name").and_then(Value::as_str) else {
        return;
    };
    let Some(template) = doc.pointer("/spec/template") else {
        return;
    };
    let Some(generators) = doc.pointer("/spec/generators").and_then(Value::as_array) else {
        return;
    };
    let set_namespace = doc
        .pointer("/metadata/namespace")
        .and_then(Value::as_str)
        .map(str::to_owned);
    for generator in generators {
        let Some(elements) = generator
            .pointer("/list/elements")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for element in elements {
            let Some(element_object) = element.as_object() else {
                continue;
            };
            let mut rendered = substitute_template(template, element_object);
            let Some(rendered_object) = rendered.as_object_mut() else {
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
                metadata
                    .entry("namespace".to_owned())
                    .or_insert_with(|| set_namespace.clone().map_or(Value::Null, Value::String));
            }
            if let Some(application) = parse_application(
                &rendered,
                ApplicationOrigin::ApplicationSet {
                    set: set_name.to_owned(),
                },
            ) {
                applications.push(application);
            }
        }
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
        .and_then(Value::as_str)?
        .to_owned();
    let spec = doc.get("spec").and_then(Value::as_object);
    let project = spec
        .and_then(|spec| spec.get("project"))
        .and_then(Value::as_str)
        .unwrap_or("default")
        .to_owned();
    let destination = spec
        .and_then(|spec| spec.get("destination"))
        .and_then(Value::as_object)
        .and_then(|destination| destination.get("namespace"))
        .and_then(Value::as_str)
        .map(str::to_owned);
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
    let source_path = sources
        .iter()
        .find_map(|source| source.get("path").and_then(Value::as_str))
        .map(str::to_owned);
    let sync_policy = spec.and_then(|spec| spec.get("syncPolicy")).cloned();
    Some(Application {
        name,
        project,
        destination,
        source_repos,
        source_path,
        sync_policy,
        origin,
    })
}

/// Evaluates namespace declaration requirements for selected Applications,
/// their referenced projects (or all rendered projects in an unfiltered run),
/// rendered profile Namespace objects, and the explicit `kube-system`
/// exemption.
pub(crate) fn evaluate_namespace_declarations(
    selected_apps: &[&Application],
    projects: &BTreeMap<String, Project>,
    declared: &BTreeSet<String>,
    include_all_projects: bool,
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) {
    for application in selected_apps {
        let Some(namespace) = application.destination.as_deref() else {
            continue;
        };
        if namespace == "*" {
            continue;
        }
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
            let Some(namespace) = destination.namespace.as_deref() else {
                continue;
            };
            if namespace == "*" || !seen.insert(namespace) {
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

/// Evaluates `AppProject` admission for selected Applications and their rendered
/// prod/kind profile documents.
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
        if let Some(namespace) = application.destination.as_deref()
            && namespace != "*"
            && !project.allows_destination(namespace)
        {
            findings.push(policy_finding(
                "project-destination",
                format!("app {}", application.name),
                format!(
                    "Application/{} destination namespace {namespace:?} is not allowed by AppProject/{} destinations",
                    application.name, project.name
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
            format!("app {} ({})", application.name, profile.as_str()),
            format!(
                "Application/{} {profile} {api_version} {kind}/{name}: unknown scope for custom resource group {group:?} (no CRD or known scope entry; fail closed)",
                application.name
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
            format!("app {} ({})", application.name, profile.as_str()),
            format!(
                "Application/{} {profile} {api_version} {location} is not allowed by AppProject/{} ({})",
                application.name,
                project.name,
                project.rules_name(resource_scope)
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
        let Some(policy) = application.sync_policy.as_ref().and_then(Value::as_object) else {
            continue;
        };
        if policy.contains_key("syncOptions") && policy.get("automated").is_none_or(Value::is_null)
        {
            findings.push(policy_finding(
                "sync-policy-automated",
                format!("app {}", application.name),
                format!(
                    "Application/{} sets spec.syncPolicy.syncOptions without spec.syncPolicy.automated; Argo CD replaces the entire syncPolicy, losing automated sync",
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
        Application, ApplicationOrigin, Project, evaluate_namespace_declarations,
        evaluate_project_admission, evaluate_root_and_sync_policies, extract_applications,
        find_direct_application, parse_projects,
    };
    use crate::policies::scope::ScopeResolver;
    use crate::render::Profile;
    use crate::report::Finding;

    fn project(name: &str, spec: &serde_json::Value) -> serde_json::Value {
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
                "destination": {"namespace": namespace},
                "source": {"repoURL": repo, "path": name}
            }
        })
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

    fn app(name: &str, project: &str, namespace: &str, repo: &str) -> Application {
        Application {
            name: name.to_owned(),
            project: project.to_owned(),
            destination: Some(namespace.to_owned()),
            source_repos: vec![repo.to_owned()],
            source_path: Some(name.to_owned()),
            sync_policy: None,
            origin: ApplicationOrigin::Direct,
        }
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
        let applications = extract_applications(&docs);
        assert_eq!(
            applications
                .iter()
                .map(|application| application.name.as_str())
                .collect::<Vec<_>>(),
            vec!["one", "two"]
        );
        assert_eq!(applications[0].destination.as_deref(), Some("one-ns"));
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
        let demo_app = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
        let deployment = document("apps/v1", "Deployment", "app-ns", "demo");
        let network_policy = document("networking.k8s.io/v1", "NetworkPolicy", "app-ns", "demo");
        let config_map = document("v1", "ConfigMap", "app-ns", "demo");
        let documents = [
            (Profile::Prod, deployment),
            (Profile::Prod, network_policy),
            (Profile::Kind, config_map),
        ];
        let (checks, findings) = evaluate_admission_docs(&projects, &demo_app, &documents);
        assert_eq!(checks, 4);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("[project-resource]"));
        assert!(findings[0].message.contains("NetworkPolicy/demo"));
        assert!(findings[0].message.contains("namespaceResourceBlacklist"));
        assert_eq!(findings[0].subject.as_deref(), Some("app demo (prod)"));

        // A cluster-scoped resource with no whitelist entry is denied because
        // the rendered template materializes an empty clusterResourceWhitelist.
        let cluster_role = (
            Profile::Prod,
            document("rbac.authorization.k8s.io/v1", "ClusterRole", "", "other"),
        );
        let (_, findings) = evaluate_admission_docs(&projects, &demo_app, &[cluster_role]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("ClusterRole/other"));
        assert!(findings[0].message.contains("clusterResourceWhitelist"));
    }

    #[test]
    fn allows_named_cluster_whitelist_entries() {
        let projects = base_projects();
        let cluster_app = app(
            "demo",
            "cluster-proj",
            "any",
            "https://github.com/mkroman/k8s",
        );
        let cluster_role = (
            Profile::Kind,
            document("rbac.authorization.k8s.io/v1", "ClusterRole", "", "allowed"),
        );
        let (_, findings) = evaluate_admission_docs(&projects, &cluster_app, &[cluster_role]);
        assert!(findings.is_empty(), "{findings:?}");

        let denied_role = (
            Profile::Kind,
            document("rbac.authorization.k8s.io/v1", "ClusterRole", "", "denied"),
        );
        let (_, findings) = evaluate_admission_docs(&projects, &cluster_app, &[denied_role]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("ClusterRole/denied"));
    }

    #[test]
    fn rejects_unknown_custom_resource_scope() {
        let projects = base_projects();
        let app = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
        let widget = document("example.test/v1", "Widget", "app-ns", "demo");
        let mut docs: BTreeMap<String, Vec<(Profile, &serde_json::Value)>> = BTreeMap::new();
        docs.insert("demo".to_owned(), vec![(Profile::Kind, &widget)]);
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_project_admission(
            &[&app],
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

        // kube-system is exempt without being declared.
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

        // An app-rendered Namespace declaration (for example cnpg-system) is enough.
        let cnpg_app = app("cloudnative-pg", "proj", "cnpg-system", "*");
        let cnpg_projects = parse_projects(&[project(
            "proj",
            &json!({
                "sourceRepos": ["*"],
                "destinations": [{"namespace": "cnpg-system"}]
            }),
        )]);
        let cnpg_declared = BTreeSet::from(["cnpg-system".to_owned()]);
        let (_, findings) = evaluate_namespace_docs(&cnpg_projects, &cnpg_app, &cnpg_declared);
        assert!(findings.is_empty(), "{findings:?}");
    }

    fn root_and_argo_apps() -> (Application, Application) {
        let root = Application {
            name: "apps".to_owned(),
            project: "production".to_owned(),
            destination: Some("argocd".to_owned()),
            source_repos: vec!["https://github.com/mkroman/k8s.git".to_owned()],
            source_path: Some("apps".to_owned()),
            sync_policy: Some(json!({
                "automated": {},
                "syncOptions": ["ServerSideApply=true", "ServerSideDiff=true"]
            })),
            origin: ApplicationOrigin::Direct,
        };
        let argo_cd = Application {
            name: "argo-cd".to_owned(),
            project: "production".to_owned(),
            destination: Some("argocd".to_owned()),
            source_repos: vec!["https://github.com/mkroman/k8s".to_owned()],
            source_path: Some("argo-cd/overlays/production".to_owned()),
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

    #[test]
    fn rejects_sync_options_without_automated_block() {
        let mut app = app("demo", "proj", "app-ns", "https://github.com/mkroman/k8s");
        app.sync_policy = Some(json!({"syncOptions": ["ServerSideApply=true"]}));
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_root_and_sync_policies(None, None, &[app], &mut checks, &mut findings);
        let sync_finding = findings
            .iter()
            .find(|finding| finding.message.contains("[sync-policy-automated]"))
            .expect("guard finding");
        assert_eq!(sync_finding.subject.as_deref(), Some("app demo"));
        assert!(sync_finding.message.contains("syncOptions"));
        assert!(sync_finding.message.contains("automated"));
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
}
