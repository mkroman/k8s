//! Loading and conversion orchestration for the catalogue adapter.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use super::CatalogError;
use super::convert::{AppConversion, application_set_applications, namespace_spec, project_spec};
use super::index::{
    CatalogSuite, destination_namespace, index_applications, index_namespaces, index_projects,
};
use super::model::{E2eCatalog, ValuesCatalog};
use crate::manifest::HelmRepository;

/// Reads both catalogues and converts the test subset to native manifest
/// values.
pub(in crate::manifest) fn load(
    root: &Path,
    apps_path: &Path,
    e2e_path: &Path,
    common_values: Option<&Path>,
) -> Result<CatalogSuite, CatalogError> {
    let values: ValuesCatalog = read_yaml(apps_path)?;
    let e2e: E2eCatalog = read_yaml(e2e_path)?;

    let projects = index_projects(values.projects)?;
    let namespaces = index_namespaces(values.namespaces)?;
    let mut catalog_applications = values.applications;
    catalog_applications.extend(application_set_applications(values.application_sets)?);
    let applications = index_applications(catalog_applications)?;

    let conversion = AppConversion {
        root,
        apps_path,
        upgrade_defaults: &e2e.defaults.upgrade,
        common_values,
        applications: &applications,
        projects: &projects,
    };

    let mut selected_projects = BTreeSet::new();
    let mut selected_namespaces = BTreeSet::new();
    for (name, app) in &e2e.apps {
        let (catalog_app, project) = conversion.resolve(name)?;
        for required in &app.requires {
            if !e2e.apps.contains_key(required) {
                return Err(CatalogError::MissingE2eApp {
                    app: name.clone(),
                    required: required.clone(),
                });
            }
        }
        selected_projects.insert(catalog_app.project.clone());
        selected_namespaces.insert(destination_namespace(catalog_app, project)?);
    }

    for project_name in &selected_projects {
        let Some(project) = projects.get(project_name) else {
            continue;
        };
        for destination in &project.destinations {
            if destination.namespace != "*" {
                selected_namespaces.insert(destination.namespace.clone());
            }
        }
    }

    let converted_projects = projects
        .order
        .iter()
        .filter(|name| selected_projects.contains(*name))
        .map(|name| project_spec(&projects.items[name]))
        .collect::<Result<Vec<_>, _>>()?;

    let converted_namespaces = selected_namespaces
        .iter()
        .map(|name| namespace_spec(name, namespaces.get(name)))
        .collect::<Result<Vec<_>, _>>()?;

    let converted_apps = e2e
        .apps
        .iter()
        .map(|(name, app)| conversion.app_spec(name, app))
        .collect::<Result<Vec<_>, _>>()?;

    Ok(CatalogSuite {
        projects: converted_projects,
        namespaces: converted_namespaces,
        apps: converted_apps,
        helm_repositories: e2e
            .helm_repositories
            .into_iter()
            .map(|repository| HelmRepository {
                name: repository.name,
                url: repository.url,
            })
            .collect(),
    })
}

/// Reads a YAML catalogue file.
pub(super) fn read_yaml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, CatalogError> {
    let source = fs::read_to_string(path).map_err(|source| CatalogError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    yaml_serde::from_str(&source).map_err(|source| CatalogError::Parse {
        path: path.to_path_buf(),
        source,
    })
}
