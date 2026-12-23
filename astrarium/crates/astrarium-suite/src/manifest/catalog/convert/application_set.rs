//! Expansion of production applicationSet entries into applications.

use std::collections::BTreeMap;

use super::super::CatalogError;
use super::super::model::{
    CatalogApplication, CatalogApplicationSet, CatalogDestination, CatalogHelm, CatalogSource,
};

pub(in crate::manifest::catalog) fn application_set_applications(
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
                e2e: element.e2e,
            });
        }
    }
    Ok(applications)
}
