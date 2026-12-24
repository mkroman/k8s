//! Typed cross-resource Layer 1 policies.
//!
//! This stage consumes the rendered outputs of the Helm and Kustomize stages
//! (plus worktree CRD manifests for resource scope resolution) and validates
//! `AppProject` admission, namespace declarations, root/sync policies and the
//! shared e2e probe contract. When root manifests (`apps` chart defaults or
//! `argo-cd/overlays/production`) were excluded by `--path` filters, minimal
//! dedicated renders are performed so policies remain complete.
//!
//! Findings carry a stable rule id in brackets, a subject identifying the
//! application/profile or project, and the Kubernetes kind/name where a
//! rendered workload object is involved. Policy `checks` counts attempted
//! target evaluations (applications, rendered profile objects, destination
//! namespaces, probe Jobs/RBAC resources and root/sync Applications).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use astrarium_suite::split_kubernetes_documents;
use astrarium_toolchain::command::CommandRunner;
use serde_json::Value;

use crate::catalog::{Catalog, CatalogEntry, load_local_e2e_metadata};
use crate::check::StageFilters;
use crate::command::preflight;
use crate::config::RepoConfig;
use crate::helm;
use crate::kustomize::{self, KustomizationOutput};
use crate::render::{Profile, RenderedUnit};
use crate::report::{Finding, Report};
use crate::tools::ToolProbe;
use crate::worktree;

mod probe;
mod project;
mod scope;

use scope::ScopeResolver;

/// Stage name used in policy findings and summaries.
pub const STAGE: &str = "policies";

const APPS_CHART_DIR: &str = "apps";
const ARGO_CD_OVERLAY_DIR: &str = "argo-cd/overlays/production";

struct ParsedUnit {
    app: Option<String>,
    profile: Profile,
    source_dir: PathBuf,
    docs: Vec<Value>,
}

struct ParsedKustomization {
    directory: PathBuf,
    docs: Vec<Value>,
}

/// Runs the cross-resource policy stage against `root`.
///
/// The caller provides the successful Helm and Kustomize renders and all
/// worktree Kustomization outputs collected by the prerequisite render stages.
/// Missing root manifests are rendered on demand with `runner`.
#[allow(clippy::too_many_arguments)]
pub async fn run(
    root: &Path,
    filters: &StageFilters,
    helm_rendered: &[RenderedUnit],
    kustomize_rendered: &[RenderedUnit],
    kustomization_outputs: &[KustomizationOutput],
    runner: Arc<dyn CommandRunner>,
    tool_probe: &dyn ToolProbe,
) -> Report {
    let mut checks = 0_usize;
    let mut findings = Vec::new();
    let config = match RepoConfig::load(root) {
        Ok(config) => config,
        Err(error) => {
            checks += 1;
            findings.push(
                policy_finding("repo-config", "astrarium.toml", error.to_string())
                    .with_path(PathBuf::from("astrarium.toml")),
            );
            return build_report(checks, findings);
        }
    };
    let entries = load_entries(root, &config, &mut checks, &mut findings);
    let inputs = load_inputs(
        root,
        &config,
        RawRenders {
            helm_rendered,
            kustomize_rendered,
            kustomization_outputs,
        },
        Arc::clone(&runner),
        tool_probe,
        &mut checks,
        &mut findings,
    )
    .await;
    let parsed_units = &inputs.parsed_units;
    let parsed_kustomizations = &inputs.parsed_kustomizations;
    let root_apps_docs = inputs.root_apps_docs();
    let argo_docs = inputs.argo_docs();

    let mut projects = project::parse_projects(root_apps_docs);
    projects.extend(project::parse_projects(argo_docs));
    report_malformed_projects(&projects, &mut checks, &mut findings);
    let (workload_apps, expansion_issues) = project::extract_applications(root_apps_docs);
    for issue in expansion_issues {
        checks += 1;
        findings.push(policy_finding(
            "applicationset-generator",
            issue.subject,
            issue.message,
        ));
    }
    let root_app = project::find_direct_application(argo_docs, "apps");
    let argo_cd_app = workload_apps.iter().find(|app| app.name == "argo-cd");
    let selected_apps: Vec<&project::Application> = workload_apps
        .iter()
        .filter(|application| application_selected(root, application, filters))
        .collect();

    let profile_docs = build_profile_docs(parsed_units, argo_docs);
    let probe_profiles = build_probe_profiles(parsed_units);
    let probe_entries = build_probe_entries(root, &entries, filters);
    let declared_namespaces = collect_declared_namespaces(root_apps_docs, argo_docs, parsed_units);
    let mut scope = collect_scope(
        root_apps_docs,
        argo_docs,
        parsed_units,
        parsed_kustomizations,
    );
    collect_worktree_crds(root, &mut scope, &mut checks, &mut findings);

    project::evaluate_namespace_declarations(
        &selected_apps,
        &projects,
        &declared_namespaces,
        filters_are_unfiltered(filters),
        &mut checks,
        &mut findings,
    );
    if let Some(root_application) = root_app.as_ref() {
        project::evaluate_root_admission(
            root_application,
            root_apps_docs,
            &projects,
            &declared_namespaces,
            &scope,
            &mut checks,
            &mut findings,
        );
    }
    project::evaluate_project_admission(
        &selected_apps,
        &projects,
        &profile_docs,
        &scope,
        &mut checks,
        &mut findings,
    );
    project::evaluate_root_and_sync_policies(
        root_app.as_ref(),
        argo_cd_app,
        &workload_apps,
        &mut checks,
        &mut findings,
    );
    probe::evaluate_probe_contract(&probe_entries, &probe_profiles, &mut checks, &mut findings);
    build_report(checks, findings)
}

struct LoadedInputs {
    parsed_units: Vec<ParsedUnit>,
    parsed_kustomizations: Vec<ParsedKustomization>,
    root_apps_fallback: Option<Vec<Value>>,
    argo_fallback: Option<Vec<Value>>,
}

impl LoadedInputs {
    fn root_apps_docs(&self) -> &[Value] {
        self.parsed_units
            .iter()
            .find(|unit| {
                unit.app.is_none()
                    && unit.profile == Profile::Default
                    && unit.source_dir == Path::new(APPS_CHART_DIR)
                    && !unit.docs.is_empty()
            })
            .map_or_else(
                || self.root_apps_fallback.as_deref().unwrap_or(&[]),
                |unit| unit.docs.as_slice(),
            )
    }

    fn argo_docs(&self) -> &[Value] {
        self.parsed_kustomizations
            .iter()
            .find(|kustomization| {
                kustomization.directory == Path::new(ARGO_CD_OVERLAY_DIR)
                    && !kustomization.docs.is_empty()
            })
            .map_or_else(
                || self.argo_fallback.as_deref().unwrap_or(&[]),
                |kustomization| kustomization.docs.as_slice(),
            )
    }
}

struct RawRenders<'a> {
    helm_rendered: &'a [RenderedUnit],
    kustomize_rendered: &'a [RenderedUnit],
    kustomization_outputs: &'a [KustomizationOutput],
}

async fn load_inputs(
    root: &Path,
    config: &RepoConfig,
    renders: RawRenders<'_>,
    runner: Arc<dyn CommandRunner>,
    tool_probe: &dyn ToolProbe,
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) -> LoadedInputs {
    let mut parsed_units = parse_rendered_units(renders.helm_rendered, checks, findings);
    parsed_units.extend(parse_rendered_units(
        renders.kustomize_rendered,
        checks,
        findings,
    ));
    let parsed_kustomizations =
        parse_kustomizations(renders.kustomization_outputs, checks, findings);
    let root_apps_present = parsed_units.iter().any(|unit| {
        unit.app.is_none()
            && unit.profile == Profile::Default
            && unit.source_dir == Path::new(APPS_CHART_DIR)
            && !unit.docs.is_empty()
    });
    let root_apps_fallback = if root_apps_present {
        None
    } else {
        *checks += 1;
        render_root_apps(root, config, Arc::clone(&runner), tool_probe, findings).await
    };
    let argo_present = parsed_kustomizations.iter().any(|kustomization| {
        kustomization.directory == Path::new(ARGO_CD_OVERLAY_DIR) && !kustomization.docs.is_empty()
    });
    let argo_fallback = if argo_present {
        None
    } else {
        *checks += 1;
        render_argo_cd_overlay(root, runner, tool_probe, findings).await
    };
    LoadedInputs {
        parsed_units,
        parsed_kustomizations,
        root_apps_fallback,
        argo_fallback,
    }
}

fn build_profile_docs<'a>(
    parsed_units: &'a [ParsedUnit],
    argo_docs: &'a [Value],
) -> BTreeMap<String, Vec<(Profile, &'a Value)>> {
    let mut profile_docs: BTreeMap<String, Vec<(Profile, &'a Value)>> = BTreeMap::new();
    for unit in parsed_units {
        let Some(app) = &unit.app else {
            continue;
        };
        if !matches!(
            unit.profile,
            Profile::Prod | Profile::Kind | Profile::UpgradeFrom
        ) {
            continue;
        }
        let documents = profile_docs.entry(app.clone()).or_default();
        for document in &unit.docs {
            documents.push((unit.profile, document));
        }
    }
    if !argo_docs.is_empty() && !profile_docs.contains_key("argo-cd") {
        let documents = profile_docs.entry("argo-cd".to_owned()).or_default();
        for document in argo_docs {
            documents.push((Profile::Prod, document));
        }
    }
    profile_docs
}

fn build_probe_profiles(
    parsed_units: &[ParsedUnit],
) -> BTreeMap<String, Vec<probe::ProfileDocs<'_>>> {
    let mut probe_profiles: BTreeMap<String, Vec<probe::ProfileDocs<'_>>> = BTreeMap::new();
    for unit in parsed_units {
        if let Some(app) = &unit.app {
            probe_profiles
                .entry(app.clone())
                .or_default()
                .push(probe::ProfileDocs {
                    profile: unit.profile,
                    docs: &unit.docs,
                });
        }
    }
    probe_profiles
}

fn build_probe_entries(
    root: &Path,
    entries: &[CatalogEntry],
    filters: &StageFilters,
) -> Vec<probe::ProbeEntry> {
    entries
        .iter()
        .filter(|entry| entry_selected(root, entry, filters))
        .map(|entry| probe::ProbeEntry {
            name: entry.name.clone(),
            namespace: entry.namespace.clone(),
            helm: root.join(&entry.source).join("Chart.yaml").is_file(),
            probe: entry.e2e.as_ref().is_some_and(|metadata| metadata.probe),
        })
        .collect()
}

fn collect_declared_namespaces(
    root_apps_docs: &[Value],
    argo_docs: &[Value],
    parsed_units: &[ParsedUnit],
) -> BTreeSet<String> {
    let mut declared = BTreeSet::new();
    collect_namespace_names(root_apps_docs, &mut declared);
    collect_namespace_names(argo_docs, &mut declared);
    // Only an application's production profile may contribute its own
    // Namespace (currently cloudnative-pg's cnpg-system); dormant chart
    // defaults, kind-only overlays and unrelated worktree Kustomizations are
    // not declarations.
    for unit in parsed_units {
        if unit.app.is_some() && unit.profile == Profile::Prod {
            collect_namespace_names(&unit.docs, &mut declared);
        }
    }
    declared
}

fn collect_scope(
    root_apps_docs: &[Value],
    argo_docs: &[Value],
    parsed_units: &[ParsedUnit],
    parsed_kustomizations: &[ParsedKustomization],
) -> ScopeResolver {
    let mut scope = ScopeResolver::new();
    for docs in [root_apps_docs, argo_docs] {
        for document in docs {
            scope.insert_document(document);
        }
    }
    for unit in parsed_units {
        for document in &unit.docs {
            scope.insert_document(document);
        }
    }
    for kustomization in parsed_kustomizations {
        for document in &kustomization.docs {
            scope.insert_document(document);
        }
    }
    scope
}

fn build_report(checks: usize, mut findings: Vec<Finding>) -> Report {
    findings.sort();
    Report { findings, checks }
}

fn policy_finding(rule: &str, subject: impl Into<String>, message: impl Into<String>) -> Finding {
    Finding::new(STAGE, format!("[{rule}] {}", message.into())).with_subject(subject)
}

fn report_malformed_projects(
    projects: &BTreeMap<String, project::Project>,
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) {
    for project_entry in projects.values() {
        for (field, reason) in project_entry.malformed_matchers() {
            *checks += 1;
            findings.push(policy_finding(
                "project-config",
                format!("project {}", project_entry.name),
                format!(
                    "AppProject/{} matcher field {field} {reason}; malformed matcher fields fail closed and deny matching resources",
                    project_entry.name
                ),
            ));
        }
    }
}

fn load_entries(
    root: &Path,
    config: &RepoConfig,
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) -> Vec<CatalogEntry> {
    let catalog = match Catalog::load(&root.join(&config.catalog.apps)) {
        Ok(catalog) => catalog,
        Err(error) => {
            *checks += 1;
            findings.push(
                policy_finding(
                    "catalog",
                    config.catalog.apps.display().to_string(),
                    error.to_string(),
                )
                .with_path(config.catalog.apps.clone()),
            );
            return Vec::new();
        }
    };
    let (mut entries, errors) = match catalog.expand_collecting() {
        Ok(result) => result,
        Err(error) => {
            *checks += 1;
            findings.push(
                policy_finding(
                    "catalog",
                    config.catalog.apps.display().to_string(),
                    error.to_string(),
                )
                .with_path(config.catalog.apps.clone()),
            );
            return Vec::new();
        }
    };
    for error in errors {
        *checks += 1;
        findings.push(
            policy_finding(
                "catalog",
                config.catalog.apps.display().to_string(),
                error.to_string(),
            )
            .with_path(config.catalog.apps.clone()),
        );
    }
    let e2e_findings = load_local_e2e_metadata(root, &config.catalog.e2e_file, &mut entries);
    for finding in e2e_findings {
        *checks += 1;
        let mut converted = policy_finding(
            "e2e-metadata",
            finding.subject.unwrap_or_else(|| "e2e metadata".to_owned()),
            finding.message,
        );
        if let Some(path) = finding.path {
            converted = converted.with_path(path);
        }
        findings.push(converted);
    }
    entries
}

fn parse_rendered_units(
    units: &[RenderedUnit],
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) -> Vec<ParsedUnit> {
    let mut parsed = Vec::with_capacity(units.len());
    for unit in units {
        match split_kubernetes_documents(&unit.raw_yaml) {
            Ok(docs) => parsed.push(ParsedUnit {
                app: unit.app.clone(),
                profile: unit.profile,
                source_dir: unit.source_dir.clone(),
                docs,
            }),
            Err(error) => {
                *checks += 1;
                findings.push(
                    policy_finding(
                        "render-parse",
                        unit.subject.clone(),
                        format!("failed to parse rendered YAML: {error}"),
                    )
                    .with_path(unit.source_dir.clone()),
                );
            }
        }
    }
    parsed
}

fn parse_kustomizations(
    outputs: &[KustomizationOutput],
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) -> Vec<ParsedKustomization> {
    let mut parsed = Vec::with_capacity(outputs.len());
    for output in outputs {
        let display = display_directory(&output.directory);
        match split_kubernetes_documents(&output.raw_yaml) {
            Ok(docs) => parsed.push(ParsedKustomization {
                directory: output.directory.clone(),
                docs,
            }),
            Err(error) => {
                *checks += 1;
                findings.push(
                    policy_finding(
                        "render-parse",
                        format!("kustomization {display}"),
                        format!("failed to parse rendered YAML: {error}"),
                    )
                    .with_path(output.file.clone()),
                );
            }
        }
    }
    parsed
}

async fn render_root_apps(
    root: &Path,
    config: &RepoConfig,
    runner: Arc<dyn CommandRunner>,
    tool_probe: &dyn ToolProbe,
    findings: &mut Vec<Finding>,
) -> Option<Vec<Value>> {
    let missing = preflight(tool_probe, STAGE, &[config.render.helm.as_str()]);
    if !missing.is_empty() {
        for finding in missing {
            findings.push(finding);
        }
        return None;
    }
    match helm::render_chart_default(root, config, Path::new(APPS_CHART_DIR), runner).await {
        Ok(raw_yaml) => match split_kubernetes_documents(&raw_yaml) {
            Ok(docs) => Some(docs),
            Err(error) => {
                findings.push(
                    policy_finding(
                        "render-parse",
                        format!("chart {APPS_CHART_DIR} (default)"),
                        format!("failed to parse rendered YAML: {error}"),
                    )
                    .with_path(PathBuf::from("apps/Chart.yaml")),
                );
                None
            }
        },
        Err(message) => {
            findings.push(
                policy_finding(
                    "root-render",
                    format!("chart {APPS_CHART_DIR} (default)"),
                    format!("failed to render required root manifests: {message}"),
                )
                .with_path(PathBuf::from("apps/Chart.yaml")),
            );
            None
        }
    }
}

async fn render_argo_cd_overlay(
    root: &Path,
    runner: Arc<dyn CommandRunner>,
    tool_probe: &dyn ToolProbe,
    findings: &mut Vec<Finding>,
) -> Option<Vec<Value>> {
    let missing = preflight(tool_probe, STAGE, &["kustomize"]);
    if !missing.is_empty() {
        for finding in missing {
            findings.push(finding);
        }
        return None;
    }
    match kustomize::build_directory(root, Path::new(ARGO_CD_OVERLAY_DIR), runner.as_ref()).await {
        Ok(raw_yaml) => match split_kubernetes_documents(&raw_yaml) {
            Ok(docs) => Some(docs),
            Err(error) => {
                findings.push(
                    policy_finding(
                        "render-parse",
                        format!("kustomization {ARGO_CD_OVERLAY_DIR}"),
                        format!("failed to parse rendered YAML: {error}"),
                    )
                    .with_path(PathBuf::from(ARGO_CD_OVERLAY_DIR).join("kustomization.yaml")),
                );
                None
            }
        },
        Err(message) => {
            findings.push(
                policy_finding(
                    "root-render",
                    format!("kustomization {ARGO_CD_OVERLAY_DIR}"),
                    format!("failed to render required root manifests: {message}"),
                )
                .with_path(PathBuf::from(ARGO_CD_OVERLAY_DIR).join("kustomization.yaml")),
            );
            None
        }
    }
}

fn collect_worktree_crds(
    root: &Path,
    scope: &mut ScopeResolver,
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) {
    let files = match worktree::discover_files(root) {
        Ok(files) => files,
        Err(error) => {
            *checks += 1;
            findings.push(policy_finding(
                "crd-scan",
                "repository",
                format!("failed to discover worktree CRD manifests: {error}"),
            ));
            return;
        }
    };
    for relative in files {
        if !matches!(
            relative
                .extension()
                .and_then(|extension| extension.to_str()),
            Some("yaml" | "yml")
        ) {
            continue;
        }
        if relative
            .components()
            .any(|component| matches!(component.as_os_str().to_str(), Some("templates" | "charts")))
        {
            continue;
        }
        let Ok(contents) = std::fs::read_to_string(root.join(&relative)) else {
            continue;
        };
        if !contents.contains("CustomResourceDefinition") {
            continue;
        }
        let Ok(docs) = split_kubernetes_documents(&contents) else {
            continue;
        };
        for document in &docs {
            scope.insert_document(document);
        }
    }
}

fn collect_namespace_names(docs: &[Value], names: &mut BTreeSet<String>) {
    for document in docs {
        if document.get("kind").and_then(Value::as_str) == Some("Namespace")
            && let Some(name) = document.pointer("/metadata/name").and_then(Value::as_str)
        {
            names.insert(name.to_owned());
        }
    }
}

fn application_selected(
    root: &Path,
    application: &project::Application,
    filters: &StageFilters,
) -> bool {
    if !filters.apps.is_empty() && !filters.apps.iter().any(|name| name == &application.name) {
        return false;
    }
    if filters.paths.is_empty() {
        return true;
    }
    application
        .source_paths
        .iter()
        .any(|path| worktree::matches_path_filters(root, Path::new(path), &filters.paths))
}

fn filters_are_unfiltered(filters: &StageFilters) -> bool {
    filters.apps.is_empty()
        && (filters.paths.is_empty()
            || filters.paths.iter().any(|path| {
                matches!(
                    worktree::normalize_path_filter(path),
                    Ok(normalized) if normalized.as_os_str().is_empty()
                )
            }))
}

fn entry_selected(root: &Path, entry: &CatalogEntry, filters: &StageFilters) -> bool {
    (filters.apps.is_empty() || filters.apps.iter().any(|name| name == &entry.name))
        && worktree::matches_path_filters(root, &entry.source, &filters.paths)
}

fn display_directory(directory: &Path) -> String {
    if directory.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        directory.display().to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{application_selected, filters_are_unfiltered, load_entries};
    use crate::catalog::Catalog;
    use crate::check::StageFilters;
    use crate::config::RepoConfig;
    use crate::policies::project::{Application, ApplicationOrigin, Destination};

    #[test]
    fn real_repository_probe_opt_in_set_is_exactly_six_entries() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let apps = root.join("apps/values.yaml");
        assert!(apps.is_file(), "repository catalogue must be present");
        let config = RepoConfig::load(&root).expect("config");
        let mut checks = 0;
        let mut findings = Vec::new();
        let entries = load_entries(&root, &config, &mut checks, &mut findings);
        assert_eq!(checks, 0, "{findings:?}");
        assert_eq!(entries.len(), 34);
        let probes: Vec<&str> = entries
            .iter()
            .filter(|entry| entry.e2e.as_ref().is_some_and(|metadata| metadata.probe))
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(
            probes,
            vec![
                "grafana",
                "magistr",
                "mosquitto",
                "spegel",
                "stalwart",
                "vector-agent"
            ]
        );
        let catalog = Catalog::load(&apps).expect("catalog");
        let expanded = catalog.expand().expect("expanded");
        assert_eq!(expanded.len(), 34);
        assert!(
            !entries
                .iter()
                .find(|entry| entry.name == "vector-aggregator")
                .and_then(|entry| entry.e2e.as_ref())
                .is_some_and(|metadata| metadata.probe)
        );
    }

    #[test]
    fn dot_path_filter_counts_as_unfiltered_for_project_scope() {
        assert!(filters_are_unfiltered(&StageFilters::default()));
        assert!(filters_are_unfiltered(&StageFilters {
            paths: vec![PathBuf::from(".")],
            apps: Vec::new(),
        }));
        assert!(filters_are_unfiltered(&StageFilters {
            paths: vec![PathBuf::from("monitoring/..")],
            apps: Vec::new(),
        }));
        assert!(!filters_are_unfiltered(&StageFilters {
            paths: vec![PathBuf::from("monitoring")],
            apps: Vec::new(),
        }));
        assert!(!filters_are_unfiltered(&StageFilters {
            paths: Vec::new(),
            apps: vec!["demo".to_owned()],
        }));
    }

    #[test]
    fn path_filters_match_any_multi_source_path() {
        let application = Application {
            name: "multi".to_owned(),
            project: "proj".to_owned(),
            destination: Some(Destination {
                namespace: Some("app-ns".to_owned()),
                ..Destination::default()
            }),
            source_repos: vec!["*".to_owned()],
            source_paths: vec!["first".to_owned(), "second".to_owned()],
            sync_policy: None,
            origin: ApplicationOrigin::Direct,
        };
        let filters = StageFilters {
            paths: vec![PathBuf::from("second")],
            apps: Vec::new(),
        };
        assert!(application_selected(
            std::path::Path::new("/repo"),
            &application,
            &filters
        ));
    }
}
