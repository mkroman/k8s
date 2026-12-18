//! Canonical semantic snapshots of the catalog adapter's imported state.
//!
//! Change selection compares snapshots built from the Git blobs at the base
//! and head revisions instead of treating every catalog edit as a blanket
//! shared input. A snapshot mirrors the catalog-derived application,
//! project, namespace, Helm repository and shared values state without
//! validating the filesystem of historical commits.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::CatalogError;
use super::convert::{self, AppConversion, CatalogApp};
use super::index;
use super::model::{E2eCatalog, E2eDefaults, ValuesCatalog};
use crate::documents;
use crate::manifest::{ProjectSpec, ResourceKind, UpgradeSecurityProfile};
use crate::{AppName, HumanDuration, NamespaceName, ProjectName};

/// A canonical snapshot of what the catalog adapter imports.
#[derive(Clone, Debug, Default)]
pub struct CatalogSnapshot {
    apps: BTreeMap<AppName, SnapshotApp>,
    projects: BTreeMap<ProjectName, SnapshotProject>,
    namespaces: BTreeMap<NamespaceName, SnapshotNamespace>,
    helm_repositories: BTreeSet<(String, String)>,
    common_values: Option<Value>,
}

/// The semantic catalog changes between two snapshots.
#[derive(Clone, Debug, Default)]
pub struct CatalogChanges {
    apps: BTreeSet<AppName>,
    common_values_changed: bool,
}

impl CatalogChanges {
    /// Returns the head-imported applications affected by the change.
    #[must_use]
    pub const fn apps(&self) -> &BTreeSet<AppName> {
        &self.apps
    }

    /// Returns true when the configured shared values file changed semantically.
    #[must_use]
    pub const fn common_values_changed(&self) -> bool {
        self.common_values_changed
    }
}

impl CatalogSnapshot {
    /// Builds a semantic snapshot from YAML contents.
    ///
    /// `None` for a catalog source represents a missing file and is treated
    /// as an empty catalog. A configured `common_values_path` with `None`
    /// content is treated as an empty values mapping.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError`] when either YAML document cannot be parsed or
    /// converted, or when the shared values file is malformed.
    pub fn from_yaml(
        apps_path: &Path,
        e2e_path: &Path,
        apps_yaml: Option<&str>,
        e2e_yaml: Option<&str>,
        common_values_path: Option<&Path>,
        common_values_yaml: Option<&str>,
    ) -> Result<Self, CatalogError> {
        let values: ValuesCatalog = parse_or_empty(
            apps_path,
            apps_yaml,
            ValuesCatalog {
                projects: Vec::new(),
                namespaces: Vec::new(),
                applications: Vec::new(),
                application_sets: Vec::new(),
            },
        )?;
        let e2e: E2eCatalog = parse_or_empty(
            e2e_path,
            e2e_yaml,
            E2eCatalog {
                helm_repositories: Vec::new(),
                defaults: E2eDefaults::default(),
                apps: BTreeMap::new(),
            },
        )?;

        let projects = index::index_projects(values.projects)?;
        let namespaces = index::index_namespaces(values.namespaces)?;
        let mut catalog_applications = values.applications;
        catalog_applications.extend(convert::application_set_applications(
            values.application_sets,
        )?);
        let applications = index::index_applications(catalog_applications)?;

        let conversion = AppConversion {
            root: Path::new(""),
            apps_path,
            upgrade_defaults: &e2e.defaults.upgrade,
            common_values: common_values_path,
            applications: &applications,
            projects: &projects,
        };

        let mut apps = BTreeMap::new();
        for (name, app) in &e2e.apps {
            for required in &app.requires {
                if !e2e.apps.contains_key(required) {
                    return Err(CatalogError::MissingE2eApp {
                        app: name.clone(),
                        required: required.clone(),
                    });
                }
            }
            let converted = conversion.catalog_app(name, app)?;
            let key = converted.name.clone();
            apps.insert(key, SnapshotApp::from_catalog(converted));
        }

        let mut snapshot_projects = BTreeMap::new();
        for project in projects.iter_ordered() {
            let spec = convert::project_spec(project)?;
            let key = spec.name.clone();
            snapshot_projects.insert(key, SnapshotProject::from_spec(spec));
        }

        let mut snapshot_namespaces = BTreeMap::new();
        for (name, catalog) in namespaces.iter() {
            let spec = convert::namespace_spec(name, Some(catalog))?;
            let key = spec.name.clone();
            snapshot_namespaces.insert(
                key,
                SnapshotNamespace {
                    labels: spec.labels,
                    annotations: spec.annotations,
                },
            );
        }

        let helm_repositories = e2e
            .helm_repositories
            .iter()
            .map(|repository| (repository.name.clone(), repository.url.clone()))
            .collect();

        let common_values = common_values_path
            .map(|path| canonical_values(path, common_values_yaml))
            .transpose()?;

        Ok(Self {
            apps,
            projects: snapshot_projects,
            namespaces: snapshot_namespaces,
            helm_repositories,
            common_values,
        })
    }

    /// Computes the head-imported applications affected by differences from
    /// `old`.
    #[must_use]
    pub fn changed_apps(&self, old: &Self) -> CatalogChanges {
        let mut apps = BTreeSet::new();
        let common_values_changed = self.common_values != old.common_values;

        if self.helm_repositories != old.helm_repositories {
            apps.extend(self.apps.keys().cloned());
        }

        for (name, app) in &self.apps {
            if old.apps.get(name) != Some(app) {
                apps.insert(name.clone());
            }
        }

        let mut changed_projects = BTreeSet::new();
        for name in self.projects.keys().chain(old.projects.keys()) {
            if self.projects.get(name) != old.projects.get(name) {
                changed_projects.insert(name.clone());
            }
        }
        if !changed_projects.is_empty() {
            for (name, app) in &self.apps {
                let old_project = old.apps.get(name).map(|old_app| &old_app.project);
                if changed_projects.contains(&app.project)
                    || old_project.is_some_and(|project| changed_projects.contains(project))
                {
                    apps.insert(name.clone());
                }
            }
        }

        let namespace_names: BTreeSet<NamespaceName> = self
            .namespaces
            .keys()
            .chain(old.namespaces.keys())
            .cloned()
            .collect();
        let mut changed_namespaces = BTreeSet::new();
        for name in &namespace_names {
            let new_namespace = self.namespaces.get(name).cloned().unwrap_or_default();
            let old_namespace = old.namespaces.get(name).cloned().unwrap_or_default();
            if new_namespace != old_namespace {
                changed_namespaces.insert(name.clone());
            }
        }
        if !changed_namespaces.is_empty() {
            for (name, app) in &self.apps {
                let uses_new = app.uses_namespace(&changed_namespaces, &self.projects);
                let uses_old = old.apps.get(name).is_some_and(|old_app| {
                    old_app.uses_namespace(&changed_namespaces, &old.projects)
                });
                if uses_new || uses_old {
                    apps.insert(name.clone());
                }
            }
        }

        CatalogChanges {
            apps,
            common_values_changed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SnapshotApp {
    namespace: NamespaceName,
    project: ProjectName,
    source: PathBuf,
    values: Vec<PathBuf>,
    common_values: Option<PathBuf>,
    requires: Vec<AppName>,
    upgrade: Option<SnapshotUpgrade>,
    requires_fresh_image: bool,
    requires_containerd_config: bool,
    stale_probe_resources: Option<SnapshotStaleProbeResources>,
    resources: Vec<SnapshotResourceRef>,
    prometheus_targets: Option<SnapshotPrometheusTargets>,
    timeout_seconds: Option<u64>,
    sync_policy: SnapshotSyncPolicy,
    annotations: BTreeMap<String, String>,
}

impl SnapshotApp {
    fn from_catalog(app: CatalogApp) -> Self {
        let upgrade = app.upgrade.map(|upgrade| {
            if upgrade.enabled {
                SnapshotUpgrade::Enabled {
                    from_values: upgrade
                        .from_values
                        .iter()
                        .map(|path| crate::manifest::normalize_lexically(path))
                        .collect(),
                    container: upgrade.container,
                    data_path: upgrade.data_path,
                    timeout_seconds: upgrade.timeout_seconds,
                    security_profile: upgrade.security_profile,
                    verify_pvc_retention: upgrade.verify_pvc_retention,
                }
            } else {
                SnapshotUpgrade::Disabled
            }
        });

        let mut requires = app.requires;
        requires.sort();
        requires.dedup();

        let stale_probe_resources = app.stale_probe_resources.map(|stale| {
            let mut resource_names = stale.resource_names;
            resource_names.sort();
            resource_names.dedup();
            let mut pod_label_selectors = stale.pod_label_selectors;
            pod_label_selectors.sort();
            pod_label_selectors.dedup();
            SnapshotStaleProbeResources {
                namespace: stale.namespace,
                resource_names,
                pod_label_selectors,
            }
        });

        let resources: BTreeSet<SnapshotResourceRef> = app
            .resources
            .into_iter()
            .map(|resource| SnapshotResourceRef {
                api_version: resource.api_version,
                kind: resource.kind,
                namespace: resource.namespace,
                name: resource.name,
            })
            .collect();

        let prometheus_targets = app.prometheus_targets.map(|targets| {
            let mut jobs = targets.jobs;
            jobs.sort();
            jobs.dedup();
            SnapshotPrometheusTargets {
                namespace: targets.namespace,
                service: targets.service,
                port: targets.port,
                jobs,
            }
        });

        let policy = app.sync_policy;

        Self {
            namespace: app.namespace,
            project: app.project,
            source: app.source,
            values: app.values,
            common_values: app.common_values,
            requires,
            upgrade,
            requires_fresh_image: app.requires_fresh_image,
            requires_containerd_config: app.requires_containerd_config,
            stale_probe_resources,
            resources: resources.into_iter().collect(),
            prometheus_targets,
            timeout_seconds: app.timeout_seconds,
            sync_policy: SnapshotSyncPolicy {
                automated: policy.automated,
                prune: policy.prune,
                self_heal: policy.self_heal,
                sync_options: policy.sync_options.into_iter().collect(),
                retry_limit: policy.retry_limit,
                retry_backoff: policy.retry_backoff,
                retry_max_duration: policy.retry_max_duration,
            },
            annotations: app.annotations,
        }
    }

    fn uses_namespace(
        &self,
        namespaces: &BTreeSet<NamespaceName>,
        projects: &BTreeMap<ProjectName, SnapshotProject>,
    ) -> bool {
        if namespaces.contains(&self.namespace) {
            return true;
        }
        projects.get(&self.project).is_some_and(|project| {
            project.destinations.iter().any(|destination| {
                namespaces
                    .iter()
                    .any(|namespace| destination.namespace == namespace.as_str())
            })
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SnapshotUpgrade {
    Disabled,
    Enabled {
        from_values: Vec<PathBuf>,
        container: Option<String>,
        data_path: Option<String>,
        timeout_seconds: u64,
        security_profile: UpgradeSecurityProfile,
        verify_pvc_retention: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SnapshotResourceRef {
    api_version: String,
    kind: String,
    namespace: Option<NamespaceName>,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SnapshotPrometheusTargets {
    namespace: NamespaceName,
    service: String,
    port: u16,
    jobs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SnapshotStaleProbeResources {
    namespace: NamespaceName,
    resource_names: Vec<String>,
    pod_label_selectors: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SnapshotSyncPolicy {
    automated: bool,
    prune: bool,
    self_heal: bool,
    sync_options: BTreeSet<String>,
    retry_limit: u32,
    retry_backoff: HumanDuration,
    retry_max_duration: HumanDuration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SnapshotProject {
    description: Option<String>,
    source_repositories: BTreeSet<String>,
    destinations: BTreeSet<SnapshotDestination>,
    cluster_resource_whitelist: BTreeSet<(String, String)>,
    cluster_resource_blacklist: BTreeSet<(String, String)>,
    namespace_resource_whitelist: Option<BTreeSet<(String, String)>>,
    namespace_resource_blacklist: Option<BTreeSet<(String, String)>>,
}

impl SnapshotProject {
    fn from_spec(spec: ProjectSpec) -> Self {
        Self {
            description: spec.description,
            source_repositories: spec.source_repositories.into_iter().collect(),
            destinations: spec
                .destinations
                .into_iter()
                .map(|destination| SnapshotDestination {
                    server: destination.server,
                    name: destination.name,
                    namespace: destination.namespace,
                })
                .collect(),
            cluster_resource_whitelist: canonical_kinds(spec.cluster_resource_whitelist),
            cluster_resource_blacklist: canonical_kinds(spec.cluster_resource_blacklist),
            namespace_resource_whitelist: spec.namespace_resource_whitelist.map(canonical_kinds),
            namespace_resource_blacklist: spec.namespace_resource_blacklist.map(canonical_kinds),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SnapshotDestination {
    server: Option<String>,
    name: Option<String>,
    namespace: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SnapshotNamespace {
    labels: BTreeMap<String, String>,
    annotations: BTreeMap<String, String>,
}

fn canonical_kinds(kinds: Vec<ResourceKind>) -> BTreeSet<(String, String)> {
    kinds
        .into_iter()
        .map(|kind| (kind.group, kind.kind))
        .collect()
}

fn parse_or_empty<T: DeserializeOwned>(
    path: &Path,
    source: Option<&str>,
    empty: T,
) -> Result<T, CatalogError> {
    source.map_or_else(
        || Ok(empty),
        |source| {
            yaml_serde::from_str(source).map_err(|source| CatalogError::Parse {
                path: path.to_path_buf(),
                source,
            })
        },
    )
}

fn canonical_values(path: &Path, source: Option<&str>) -> Result<Value, CatalogError> {
    let Some(source) = source else {
        return Ok(Value::Object(Map::new()));
    };
    if source.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let value: Value = yaml_serde::from_str(source).map_err(|source| CatalogError::Parse {
        path: path.to_path_buf(),
        source,
    })?;
    match value {
        Value::Null => Ok(Value::Object(Map::new())),
        Value::Object(map) => Ok(Value::Object(map)),
        other => Err(CatalogError::Values {
            path: path.to_path_buf(),
            message: format!(
                "the document root must be a mapping, found {}",
                documents::json_type(&other)
            ),
        }),
    }
}
