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
    pub(super) const fn new() -> Self {
        Self {
            items: BTreeMap::new(),
        }
    }

    pub(super) fn insert(
        &mut self,
        kind: &'static str,
        name: String,
        value: T,
    ) -> Result<(), CatalogError> {
        if self.items.insert(name.clone(), value).is_some() {
            return Err(CatalogError::Duplicate { kind, name });
        }
        Ok(())
    }

    pub(super) fn get(&self, name: &str) -> Option<&T> {
        self.items.get(name)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&str, &T)> {
        self.items
            .iter()
            .map(|(name, value)| (name.as_str(), value))
    }
}

/// Projects keyed by name, preserving the declaration order that decides the
/// order of the created `AppProjects`.
pub(super) struct ProjectIndex {
    order: Vec<String>,
    items: Indexed<CatalogProject>,
}

impl ProjectIndex {
    const fn new() -> Self {
        Self {
            order: Vec::new(),
            items: Indexed::new(),
        }
    }

    fn insert(&mut self, project: CatalogProject) -> Result<(), CatalogError> {
        let name = project.name.clone();
        self.items.insert("project", name.clone(), project)?;
        self.order.push(name);
        Ok(())
    }

    pub(super) fn get(&self, name: &str) -> Option<&CatalogProject> {
        self.items.get(name)
    }

    pub(super) fn iter_ordered(&self) -> impl Iterator<Item = &CatalogProject> {
        self.order.iter().filter_map(|name| self.items.get(name))
    }
}

pub(super) fn index_projects(projects: Vec<CatalogProject>) -> Result<ProjectIndex, CatalogError> {
    let mut indexed = ProjectIndex::new();
    for project in projects {
        indexed.insert(project)?;
    }
    Ok(indexed)
}

pub(super) fn index_namespaces(
    namespaces: Vec<CatalogNamespace>,
) -> Result<Indexed<CatalogNamespace>, CatalogError> {
    let mut indexed = Indexed::new();
    for namespace in namespaces {
        let name = namespace.name.clone();
        indexed.insert("namespace", name, namespace)?;
    }
    Ok(indexed)
}

pub(super) fn index_applications(
    applications: Vec<CatalogApplication>,
) -> Result<Indexed<CatalogApplication>, CatalogError> {
    let mut indexed = Indexed::new();
    for application in applications {
        let name = application.name.clone();
        indexed.insert("application", name, application)?;
    }
    Ok(indexed)
}

pub(super) fn destination_namespace(
    app: &CatalogApplication,
    project: &CatalogProject,
) -> Result<String, CatalogError> {
    if let Some(destination) = &app.destination {
        return concrete_namespace(app, project, &destination.namespace);
    }

    let Some(destination) = project.destinations.first() else {
        return Err(CatalogError::MissingNamespace {
            app: app.name.clone(),
            project: project.name.clone(),
        });
    };
    concrete_namespace(app, project, &destination.namespace)
}

fn concrete_namespace(
    app: &CatalogApplication,
    project: &CatalogProject,
    namespace: &str,
) -> Result<String, CatalogError> {
    if namespace.trim().is_empty() {
        return Err(CatalogError::MissingNamespace {
            app: app.name.clone(),
            project: project.name.clone(),
        });
    }
    if namespace == "*" {
        return Err(CatalogError::WildcardNamespace {
            app: app.name.clone(),
            project: project.name.clone(),
        });
    }
    Ok(namespace.to_owned())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::CatalogError;
    use super::super::model::{
        CatalogApplication, CatalogDestination, CatalogProject, CatalogSource,
    };
    use super::Indexed;

    fn catalog_project(name: &str, namespaces: &[&str]) -> CatalogProject {
        CatalogProject {
            name: name.to_owned(),
            description: None,
            destinations: namespaces
                .iter()
                .map(|namespace| CatalogDestination {
                    server: None,
                    name: None,
                    namespace: (*namespace).to_owned(),
                })
                .collect(),
            source_repositories: Vec::new(),
            cluster_resource_whitelist: None,
            cluster_resource_blacklist: None,
            namespace_resource_whitelist: None,
            namespace_resource_blacklist: None,
        }
    }

    fn catalog_application(name: &str, destination: Option<&str>) -> CatalogApplication {
        CatalogApplication {
            name: name.to_owned(),
            project: "alpha".to_owned(),
            destination: destination.map(|namespace| CatalogDestination {
                server: None,
                name: None,
                namespace: namespace.to_owned(),
            }),
            source: CatalogSource {
                path: "app".to_owned(),
                helm: None,
            },
            annotations: BTreeMap::new(),
            sync_policy: None,
        }
    }

    #[test]
    fn indexed_insert_reports_duplicates() {
        let mut indexed = Indexed::new();
        indexed
            .insert("namespace", "alpha".to_owned(), 1)
            .expect("first insert");
        assert_eq!(indexed.get("alpha"), Some(&1));

        let error = indexed
            .insert("namespace", "alpha".to_owned(), 2)
            .expect_err("duplicate");
        assert!(
            matches!(
                error,
                CatalogError::Duplicate { kind, ref name }
                    if kind == "namespace" && name == "alpha"
            ),
            "{error:?}"
        );
        assert!(indexed.get("missing").is_none());
    }

    #[test]
    fn project_index_preserves_declaration_order_and_rejects_duplicates() {
        let index = super::index_projects(vec![
            catalog_project("zeta", &[]),
            catalog_project("alpha", &[]),
        ])
        .expect("projects");
        assert_eq!(
            index
                .iter_ordered()
                .map(|project| project.name.as_str())
                .collect::<Vec<_>>(),
            ["zeta", "alpha"]
        );
        assert_eq!(
            index.get("alpha").map(|project| project.name.as_str()),
            Some("alpha")
        );
        assert!(index.get("missing").is_none());

        let Err(error) = super::index_projects(vec![
            catalog_project("alpha", &[]),
            catalog_project("alpha", &[]),
        ]) else {
            panic!("duplicate project accepted");
        };
        assert!(
            matches!(
                error,
                CatalogError::Duplicate { kind: "project", ref name } if name == "alpha"
            ),
            "{error:?}"
        );
    }

    #[test]
    fn destination_namespace_rejects_blank_and_wildcard_namespaces() {
        let app = catalog_application("alpha", Some("*"));
        let project = catalog_project("alpha", &["fallback"]);
        assert!(matches!(
            super::destination_namespace(&app, &project),
            Err(CatalogError::WildcardNamespace { .. })
        ));

        let app = catalog_application("alpha", Some("  "));
        assert!(matches!(
            super::destination_namespace(&app, &project),
            Err(CatalogError::MissingNamespace { .. })
        ));

        let app = catalog_application("alpha", Some(" * "));
        assert_eq!(
            super::destination_namespace(&app, &project).expect("padded namespace"),
            " * "
        );

        let app = catalog_application("alpha", Some("custom"));
        assert_eq!(
            super::destination_namespace(&app, &project).expect("app namespace"),
            "custom"
        );

        let app = catalog_application("alpha", None);
        let empty_project = catalog_project("alpha", &[]);
        assert!(matches!(
            super::destination_namespace(&app, &empty_project),
            Err(CatalogError::MissingNamespace { .. })
        ));

        let wildcard_project = catalog_project("alpha", &["*"]);
        assert!(matches!(
            super::destination_namespace(&app, &wildcard_project),
            Err(CatalogError::WildcardNamespace { .. })
        ));

        let blank_project = catalog_project("alpha", &[" "]);
        assert!(matches!(
            super::destination_namespace(&app, &blank_project),
            Err(CatalogError::MissingNamespace { .. })
        ));

        let fallback_project = catalog_project("alpha", &["fallback"]);
        assert_eq!(
            super::destination_namespace(&app, &fallback_project).expect("fallback namespace"),
            "fallback"
        );
    }
}
