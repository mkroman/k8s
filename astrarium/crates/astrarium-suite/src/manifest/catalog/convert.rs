//! Conversion of the YAML catalogue entries into native manifest values.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::CatalogError;
use super::index::{Indexed, ProjectIndex, destination_namespace};
use super::model::{
    CatalogApplication, CatalogApplicationSet, CatalogDestination, CatalogHelm, CatalogNamespace,
    CatalogProject, CatalogPrometheusTargets, CatalogResourceKind, CatalogResourceRef,
    CatalogSource, CatalogStaleProbeResources, CatalogUpgrade, CatalogUpgradeDefaults, E2eApp,
};
use crate::manifest::{
    AppSpec, HelmOptions, KustomizeOptions, NamespaceSpec, ProjectDestination, ProjectSpec,
    PrometheusTargets, RendererKind, ResourceKind, ResourceRef, StaleProbeResources,
    SyncPolicySpec, UpgradeSecurityProfile, UpgradeSpec, default_upgrade_timeout,
    normalize_lexically,
};
use crate::{AppName, NamespaceName, ProjectName};

pub(super) fn project_spec(project: &CatalogProject) -> Result<ProjectSpec, CatalogError> {
    let cluster_resource_whitelist = convert_kinds(project.cluster_resource_whitelist.as_deref());
    let cluster_resource_blacklist = convert_kinds(project.cluster_resource_blacklist.as_deref());
    let (namespace_resource_whitelist, namespace_resource_blacklist) = namespace_lists(project);

    Ok(ProjectSpec {
        name: ProjectName::new(project.name.clone())?,
        description: project.description.clone(),
        source_repositories: project.source_repositories.clone(),
        destinations: project
            .destinations
            .iter()
            .map(|destination| ProjectDestination {
                server: destination.server.clone(),
                name: destination.name.clone(),
                namespace: destination.namespace.clone(),
            })
            .collect(),
        cluster_resource_whitelist,
        cluster_resource_blacklist,
        namespace_resource_whitelist,
        namespace_resource_blacklist,
    })
}

pub(super) fn namespace_lists(
    project: &CatalogProject,
) -> (Option<Vec<ResourceKind>>, Option<Vec<ResourceKind>>) {
    match (
        &project.namespace_resource_whitelist,
        &project.namespace_resource_blacklist,
    ) {
        (Some(whitelist), Some(blacklist)) => (
            Some(convert_kinds(Some(whitelist))),
            Some(convert_kinds(Some(blacklist))),
        ),
        (Some(whitelist), None) => (Some(convert_kinds(Some(whitelist))), None),
        (None, Some(blacklist)) => (None, Some(convert_kinds(Some(blacklist)))),
        (None, None) => (None, Some(default_namespace_blacklist())),
    }
}

fn default_namespace_blacklist() -> Vec<ResourceKind> {
    vec![
        ResourceKind {
            group: String::new(),
            kind: "ResourceQuota".to_owned(),
        },
        ResourceKind {
            group: String::new(),
            kind: "LimitRange".to_owned(),
        },
        ResourceKind {
            group: "networking.k8s.io".to_owned(),
            kind: "NetworkPolicy".to_owned(),
        },
    ]
}

pub(super) fn convert_kinds(kinds: Option<&[CatalogResourceKind]>) -> Vec<ResourceKind> {
    kinds
        .unwrap_or_default()
        .iter()
        .map(|kind| ResourceKind {
            group: kind.group.clone(),
            kind: kind.kind.clone(),
        })
        .collect()
}

pub(super) fn namespace_spec(
    name: &str,
    catalog: Option<&CatalogNamespace>,
) -> Result<NamespaceSpec, CatalogError> {
    let (labels, annotations) = catalog.map_or_else(
        || (BTreeMap::new(), BTreeMap::new()),
        |namespace| (namespace.labels.clone(), namespace.annotations.clone()),
    );
    Ok(NamespaceSpec {
        name: NamespaceName::new(name)?,
        labels,
        annotations,
    })
}

pub(super) fn application_set_applications(
    application_sets: Vec<CatalogApplicationSet>,
) -> Result<Vec<CatalogApplication>, CatalogError> {
    let mut applications = Vec::new();
    for application_set in application_sets {
        let CatalogApplicationSet {
            name: application_set_name,
            project: application_set_project,
            source,
            elements,
            sync_policy,
        } = application_set;
        for element in elements {
            let project = element
                .project
                .as_deref()
                .filter(|project| !project.is_empty())
                .or_else(|| {
                    application_set_project
                        .as_deref()
                        .filter(|project| !project.is_empty())
                })
                .map(str::to_owned)
                .ok_or_else(|| CatalogError::MissingApplicationSetProject {
                    application_set: application_set_name.clone(),
                    element: element.name.clone(),
                })?;
            let namespace = element
                .namespace
                .filter(|namespace| !namespace.is_empty())
                .unwrap_or_else(|| element.name.clone());
            applications.push(CatalogApplication {
                name: element.name,
                project,
                destination: Some(CatalogDestination {
                    server: None,
                    name: Some("in-cluster".to_owned()),
                    namespace,
                }),
                source: CatalogSource {
                    path: source.path.clone(),
                    helm: Some(CatalogHelm {
                        value_files: vec![element.value_file],
                    }),
                },
                annotations: BTreeMap::new(),
                sync_policy: sync_policy.clone(),
            });
        }
    }
    Ok(applications)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn app_spec(
    root: &Path,
    apps_path: &Path,
    name: &str,
    e2e: &E2eApp,
    upgrade_defaults: &CatalogUpgradeDefaults,
    common_values: Option<&Path>,
    applications: &Indexed<CatalogApplication>,
    projects: &ProjectIndex,
) -> Result<AppSpec, CatalogError> {
    let application = applications
        .get(name)
        .ok_or_else(|| CatalogError::MissingApplication {
            app: name.to_owned(),
            catalog: apps_path.to_path_buf(),
        })?;
    let project =
        projects
            .get(&application.project)
            .ok_or_else(|| CatalogError::MissingProject {
                app: name.to_owned(),
                project: application.project.clone(),
            })?;
    let namespace = destination_namespace(application, project)?;

    let relative = normalize_lexically(Path::new(&application.source.path));
    let source = kind_source(root, &relative, name)?;
    let source_path = root.join(&source);
    let renderer = if source_path.join("Chart.yaml").is_file() {
        RendererKind::Helm
    } else if is_kustomization_dir(&source_path) {
        RendererKind::Kustomize
    } else {
        return Err(CatalogError::UnknownRenderer {
            app: name.to_owned(),
            path: source,
        });
    };

    let mut values = application
        .source
        .helm
        .as_ref()
        .map_or_else(Vec::new, |helm| {
            helm.value_files
                .iter()
                .map(|path| normalize_lexically(path))
                .collect()
        });
    if renderer == RendererKind::Helm {
        let kind_values = PathBuf::from("values-kind.yaml");
        if source_path.join(&kind_values).is_file() && !values.contains(&kind_values) {
            values.push(kind_values);
        }
    }

    let watch = if source == relative {
        Vec::new()
    } else {
        vec![relative]
    };

    Ok(AppSpec {
        name: AppName::new(name)?,
        namespace: NamespaceName::new(namespace)?,
        project: Some(ProjectName::new(application.project.clone())?),
        source,
        watch,
        renderer,
        values,
        common_values: common_values.map(Path::to_path_buf),
        inline_values: BTreeMap::new(),
        requires: e2e
            .requires
            .iter()
            .map(|required| AppName::new(required.clone()))
            .collect::<Result<_, _>>()?,
        upgrade: e2e
            .upgrade
            .as_ref()
            .map(|upgrade| upgrade_spec(name, upgrade, upgrade_defaults))
            .transpose()?,
        requires_fresh_image: e2e.requires_fresh_image,
        requires_containerd_config: e2e.requires_containerd_config,
        stale_probe_resources: e2e
            .stale_probe_resources
            .as_ref()
            .map(stale_probe_resources)
            .transpose()?,
        resources: e2e
            .resources
            .iter()
            .map(resource_ref)
            .collect::<Result<_, _>>()?,
        prometheus_targets: e2e
            .prometheus_targets
            .as_ref()
            .map(prometheus_targets)
            .transpose()?,
        timeout_seconds: e2e.timeout_seconds,
        sync_policy: sync_policy(application, e2e.retry_limit),
        annotations: application.annotations.clone(),
        helm: HelmOptions::default(),
        kustomize: KustomizeOptions::default(),
    })
}

pub(super) fn upgrade_spec(
    app: &str,
    upgrade: &CatalogUpgrade,
    defaults: &CatalogUpgradeDefaults,
) -> Result<UpgradeSpec, CatalogError> {
    let security_profile = upgrade
        .security_profile
        .as_deref()
        .or(defaults.security_profile.as_deref())
        .unwrap_or("restricted");
    let security_profile = match security_profile {
        "restricted" => UpgradeSecurityProfile::Restricted,
        "none" => UpgradeSecurityProfile::None,
        other => {
            return Err(CatalogError::InvalidUpgradeProfile {
                app: app.to_owned(),
                value: other.to_owned(),
            });
        }
    };
    Ok(UpgradeSpec {
        enabled: upgrade.enabled,
        from_values: upgrade.from_values.clone(),
        from_revision: None,
        container: upgrade.container.clone(),
        data_path: upgrade.data_path.clone(),
        timeout_seconds: upgrade
            .timeout_seconds
            .or(defaults.timeout_seconds)
            .unwrap_or_else(default_upgrade_timeout),
        security_profile,
        verify_pvc_retention: upgrade
            .verify_pvc_retention
            .or(defaults.verify_pvc_retention)
            .unwrap_or(true),
    })
}

pub(super) fn kind_source(root: &Path, path: &Path, app: &str) -> Result<PathBuf, CatalogError> {
    if path.is_absolute() || path.as_os_str().is_empty() {
        return Err(CatalogError::PathEscape {
            path: path.to_path_buf(),
        });
    }
    let absolute = normalize_lexically(&root.join(path));
    if !absolute.starts_with(root) {
        return Err(CatalogError::PathEscape {
            path: path.to_path_buf(),
        });
    }
    if !absolute.is_dir() {
        return Err(CatalogError::MissingSource {
            app: app.to_owned(),
            path: path.to_path_buf(),
        });
    }

    let overlay = normalize_lexically(&path.join("overlays/kind"));
    let overlay_path = root.join(&overlay);
    if is_kustomization_dir(&overlay_path) {
        Ok(overlay)
    } else {
        Ok(path.to_path_buf())
    }
}

fn is_kustomization_dir(path: &Path) -> bool {
    ["kustomization.yaml", "kustomization.yml", "Kustomization"]
        .iter()
        .any(|name| path.join(name).is_file())
}

pub(super) fn sync_policy(
    application: &CatalogApplication,
    retry_limit: Option<u32>,
) -> SyncPolicySpec {
    let mut policy =
        application
            .sync_policy
            .as_ref()
            .map_or_else(SyncPolicySpec::default, |policy| SyncPolicySpec {
                automated: policy.automated.is_some(),
                prune: policy
                    .automated
                    .as_ref()
                    .is_some_and(|automated| automated.prune),
                self_heal: policy
                    .automated
                    .as_ref()
                    .is_some_and(|automated| automated.self_heal),
                sync_options: policy.sync_options.clone(),
                ..SyncPolicySpec::default()
            });
    if let Some(limit) = retry_limit {
        policy.retry_limit = limit;
    }
    policy
}

pub(super) fn resource_ref(resource: &CatalogResourceRef) -> Result<ResourceRef, CatalogError> {
    Ok(ResourceRef {
        api_version: resource.api_version.clone(),
        kind: resource.kind.clone(),
        namespace: resource
            .namespace
            .as_deref()
            .map(NamespaceName::new)
            .transpose()?,
        name: resource.name.clone(),
    })
}

pub(super) fn prometheus_targets(
    targets: &CatalogPrometheusTargets,
) -> Result<PrometheusTargets, CatalogError> {
    Ok(PrometheusTargets {
        namespace: NamespaceName::new(targets.namespace.clone())?,
        service: targets.service.clone(),
        port: targets.port,
        jobs: targets.jobs.clone(),
    })
}

pub(super) fn stale_probe_resources(
    stale: &CatalogStaleProbeResources,
) -> Result<StaleProbeResources, CatalogError> {
    Ok(StaleProbeResources {
        namespace: NamespaceName::new(stale.namespace.clone())?,
        resource_names: stale.resource_names.clone(),
        pod_label_selectors: stale.pod_label_selectors.clone(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::test_support::{kinds, repository_root};
    use super::*;
    use crate::manifest::Manifest;

    #[test]
    fn converts_sources_renderers_and_values() {
        let manifest =
            Manifest::load(repository_root().join("astrarium.toml")).expect("repository manifest");

        let mosquitto = manifest.app("mosquitto").expect("mosquitto");
        assert_eq!(mosquitto.namespace.as_str(), "mosquitto");
        assert_eq!(
            mosquitto.project.as_ref().expect("project").as_str(),
            "mosquitto"
        );
        assert_eq!(mosquitto.source, PathBuf::from("mosquitto/overlays/kind"));
        assert_eq!(mosquitto.watch, vec![PathBuf::from("mosquitto")]);
        assert_eq!(mosquitto.renderer, RendererKind::Kustomize);
        assert_eq!(mosquitto.values, Vec::<PathBuf>::new());

        let cert_manager = manifest.app("cert-manager").expect("cert-manager");
        assert_eq!(cert_manager.namespace.as_str(), "cert-manager");
        assert_eq!(cert_manager.source, PathBuf::from("cert-manager"));
        assert_eq!(cert_manager.renderer, RendererKind::Helm);
        assert_eq!(cert_manager.values, vec![PathBuf::from("values-kind.yaml")]);

        let vector_agent = manifest.app("vector-agent").expect("vector-agent");
        assert_eq!(
            vector_agent.values,
            vec![
                PathBuf::from("values-agent.yaml"),
                PathBuf::from("values-kind.yaml")
            ]
        );
        assert_eq!(vector_agent.sync_policy.retry_limit, 20);

        let gateway = manifest.app("gateway-api").expect("gateway-api");
        assert_eq!(
            gateway.annotations.get("argocd.argoproj.io/sync-wave"),
            Some(&"-1".to_owned())
        );
        assert_eq!(
            gateway.sync_policy.sync_options,
            vec!["ApplyOutOfSyncOnly=true", "ServerSideApply=true"]
        );

        let monitoring = manifest.app("monitoring").expect("monitoring");
        assert_eq!(monitoring.source, PathBuf::from("monitoring/overlays/kind"));
        assert_eq!(monitoring.renderer, RendererKind::Kustomize);
        assert_eq!(monitoring.watch, vec![PathBuf::from("monitoring")]);
    }

    #[test]
    fn converts_project_defaults_and_lists() {
        let manifest =
            Manifest::load(repository_root().join("astrarium.toml")).expect("repository manifest");

        let agentgateway = manifest.project("agentgateway").expect("agentgateway");
        assert_eq!(
            agentgateway.source_repositories,
            vec!["https://github.com/mkroman/k8s"]
        );
        assert_eq!(
            kinds(
                agentgateway
                    .namespace_resource_blacklist
                    .as_deref()
                    .expect("default blacklist")
            ),
            vec![
                ("", "ResourceQuota"),
                ("", "LimitRange"),
                ("networking.k8s.io", "NetworkPolicy")
            ]
        );
        assert!(agentgateway.namespace_resource_whitelist.is_none());

        let monitoring = manifest.project("monitoring").expect("monitoring");
        assert_eq!(
            kinds(
                monitoring
                    .namespace_resource_blacklist
                    .as_deref()
                    .expect("explicit opt-out")
            ),
            Vec::<(&str, &str)>::new()
        );

        let mosquitto = manifest.project("mosquitto").expect("mosquitto");
        assert!(mosquitto.namespace_resource_whitelist.is_some());
        assert!(mosquitto.namespace_resource_blacklist.is_none());

        let cloudnative_pg = manifest.project("cloudnative-pg").expect("cloudnative-pg");
        assert!(kinds(&cloudnative_pg.cluster_resource_whitelist).contains(&("", "Namespace")));

        let spegel_namespace = manifest.namespace("spegel").expect("spegel namespace");
        assert_eq!(
            spegel_namespace
                .labels
                .get("pod-security.kubernetes.io/enforce")
                .map(String::as_str),
            Some("privileged")
        );
        assert!(manifest.namespace("kube-system").is_some());
        assert!(manifest.namespace("cnpg-system").is_some());
    }

    #[test]
    fn upgrade_defaults_fill_missing_app_values() {
        let upgrade = CatalogUpgrade {
            enabled: true,
            from_values: Vec::new(),
            container: Some("app".to_owned()),
            data_path: Some("/data".to_owned()),
            timeout_seconds: None,
            security_profile: None,
            verify_pvc_retention: None,
        };
        let defaults = CatalogUpgradeDefaults {
            timeout_seconds: Some(42),
            security_profile: Some("none".to_owned()),
            verify_pvc_retention: Some(false),
        };

        let spec = upgrade_spec("demo", &upgrade, &defaults).expect("upgrade spec");
        assert_eq!(spec.timeout_seconds, 42);
        assert_eq!(spec.security_profile, UpgradeSecurityProfile::None);
        assert!(!spec.verify_pvc_retention);
    }

    #[test]
    fn unknown_upgrade_security_profile_is_rejected() {
        let upgrade = CatalogUpgrade {
            enabled: true,
            from_values: Vec::new(),
            container: None,
            data_path: None,
            timeout_seconds: None,
            security_profile: Some("permissive".to_owned()),
            verify_pvc_retention: None,
        };
        let error = upgrade_spec("demo", &upgrade, &CatalogUpgradeDefaults::default())
            .expect_err("unknown profile");
        assert!(
            matches!(error, CatalogError::InvalidUpgradeProfile { ref app, ref value }
                if app == "demo" && value == "permissive"),
            "{error:?}"
        );
    }
}
