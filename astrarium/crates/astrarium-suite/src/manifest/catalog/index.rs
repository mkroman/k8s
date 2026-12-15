//! Indexing of catalogue entries and namespace resolution.

use std::collections::BTreeMap;

use super::CatalogError;
use super::model::{CatalogApplication, CatalogNamespace, CatalogProject};
use crate::manifest::{AppSpec, HelmRepository, NamespaceSpec, ProjectSpec};

/// The native manifest values produced from the catalogues.
pub(in crate::manifest) struct CatalogSuite {
    /// `AppProjects` referenced by the selected applications.
    pub projects: Vec<ProjectSpec>,
    /// Namespaces required by the selected applications and project
    /// destinations.
    pub namespaces: Vec<NamespaceSpec>,
    /// Applications selected by the e2e catalogue, including `ApplicationSet`
    /// elements.
    pub apps: Vec<AppSpec>,
    /// Helm repositories from the e2e catalogue.
    pub helm_repositories: Vec<HelmRepository>,
}

/// Catalogue entries keyed by name.
pub(super) struct Indexed<T> {
    items: BTreeMap<String, T>,
}

impl<T> Indexed<T> {
    pub(super) fn get(&self, name: &str) -> Option<&T> {
        self.items.get(name)
    }
}

/// Projects keyed by name, preserving the declaration order that decides the
/// order of the created `AppProjects`.
pub(super) struct ProjectIndex {
    pub(super) order: Vec<String>,
    pub(super) items: BTreeMap<String, CatalogProject>,
}

impl ProjectIndex {
    pub(super) fn get(&self, name: &str) -> Option<&CatalogProject> {
        self.items.get(name)
    }
}

pub(super) fn index_projects(projects: Vec<CatalogProject>) -> Result<ProjectIndex, CatalogError> {
    let mut indexed = ProjectIndex {
        order: Vec::new(),
        items: BTreeMap::new(),
    };
    for project in projects {
        let name = project.name.clone();
        if indexed.items.insert(name.clone(), project).is_some() {
            return Err(CatalogError::Duplicate {
                kind: "project",
                name,
            });
        }
        indexed.order.push(name);
    }
    Ok(indexed)
}

pub(super) fn index_namespaces(
    namespaces: Vec<CatalogNamespace>,
) -> Result<Indexed<CatalogNamespace>, CatalogError> {
    let mut indexed = Indexed {
        items: BTreeMap::new(),
    };
    for namespace in namespaces {
        let name = namespace.name.clone();
        if indexed.items.insert(name.clone(), namespace).is_some() {
            return Err(CatalogError::Duplicate {
                kind: "namespace",
                name,
            });
        }
    }
    Ok(indexed)
}

pub(super) fn index_applications(
    applications: Vec<CatalogApplication>,
) -> Result<Indexed<CatalogApplication>, CatalogError> {
    let mut indexed = Indexed {
        items: BTreeMap::new(),
    };
    for application in applications {
        let name = application.name.clone();
        if indexed.items.insert(name.clone(), application).is_some() {
            return Err(CatalogError::Duplicate {
                kind: "application",
                name,
            });
        }
    }
    Ok(indexed)
}

pub(super) fn destination_namespace(
    app: &CatalogApplication,
    project: &CatalogProject,
) -> Result<String, CatalogError> {
    if let Some(destination) = &app.destination {
        if destination.namespace.trim().is_empty() {
            return Err(CatalogError::MissingNamespace {
                app: app.name.clone(),
                project: project.name.clone(),
            });
        }
        if destination.namespace == "*" {
            return Err(CatalogError::WildcardNamespace {
                app: app.name.clone(),
                project: project.name.clone(),
            });
        }
        return Ok(destination.namespace.clone());
    }

    let Some(destination) = project.destinations.first() else {
        return Err(CatalogError::MissingNamespace {
            app: app.name.clone(),
            project: project.name.clone(),
        });
    };
    if destination.namespace == "*" {
        return Err(CatalogError::WildcardNamespace {
            app: app.name.clone(),
            project: project.name.clone(),
        });
    }
    if destination.namespace.trim().is_empty() {
        return Err(CatalogError::MissingNamespace {
            app: app.name.clone(),
            project: project.name.clone(),
        });
    }
    Ok(destination.namespace.clone())
}
