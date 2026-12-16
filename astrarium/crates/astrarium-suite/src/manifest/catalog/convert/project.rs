//! Conversion of production projects and their resource lists.

use super::super::CatalogError;
use super::super::model::{CatalogProject, CatalogResourceKind};
use crate::ProjectName;
use crate::manifest::{ProjectDestination, ProjectSpec, ResourceKind};

pub(in crate::manifest::catalog) fn project_spec(
    project: &CatalogProject,
) -> Result<ProjectSpec, CatalogError> {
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

fn namespace_lists(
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

fn convert_kinds(kinds: Option<&[CatalogResourceKind]>) -> Vec<ResourceKind> {
    kinds
        .unwrap_or_default()
        .iter()
        .map(|kind| ResourceKind {
            group: kind.group.clone(),
            kind: kind.kind.clone(),
        })
        .collect()
}
