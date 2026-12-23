//! Loading and conversion orchestration for the catalogue adapter.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

use super::CatalogError;
use super::config::CatalogUpgradeDefaults;
use super::convert;
use super::convert::AppConversion;
use super::index;
use super::index::{CatalogSuite, Indexed};
use super::model::{CatalogApplication, CatalogHelmRepository, E2eApp, E2eCatalog, ValuesCatalog};
use crate::manifest::HelmRepository;

/// Reads the production catalogue (and optional legacy e2e metadata) and
/// converts the selected test subset to native manifest values.
///
/// Inline `e2e` metadata on applications and applicationSet elements is
/// merged with the optional legacy e2e catalogue. Duplicate app names between
/// the two sources are rejected, and an empty merged e2e set is an error
/// rather than a silently empty suite.
pub(in crate::manifest) fn load(
    root: &Path,
    apps_path: &Path,
    e2e_path: Option<&Path>,
    common_values: Option<&Path>,
    upgrade_defaults: &CatalogUpgradeDefaults,
    configured_repositories: &[HelmRepository],
) -> Result<CatalogSuite, CatalogError> {
    let values: ValuesCatalog = read_yaml(apps_path)?;

    let projects = index::index_projects(values.projects)?;
    let namespaces = index::index_namespaces(values.namespaces)?;
    let mut catalog_applications = values.applications;
    catalog_applications.extend(convert::application_set_applications(
        values.application_sets,
    )?);
    let applications = index::index_applications(catalog_applications)?;

    let loaded_legacy = e2e_path
        .map(|path| -> Result<(PathBuf, E2eCatalog), CatalogError> {
            Ok((path.to_path_buf(), read_yaml(path)?))
        })
        .transpose()?;
    let legacy_path = loaded_legacy.as_ref().map(|(path, _)| path.clone());

    let mut merged_upgrade_defaults = upgrade_defaults.clone();
    let (mut e2e_apps, legacy_repositories) = match loaded_legacy {
        Some((
            _,
            E2eCatalog {
                helm_repositories,
                defaults,
                apps,
            },
        )) => {
            merge_upgrade_defaults(&mut merged_upgrade_defaults, &defaults.upgrade);
            (apps, helm_repositories)
        }
        None => (BTreeMap::new(), Vec::new()),
    };

    merge_inline_e2e(
        &mut e2e_apps,
        &applications,
        apps_path,
        legacy_path.as_deref(),
    )?;

    if e2e_apps.is_empty() {
        return Err(CatalogError::EmptyE2e {
            catalog: apps_path.to_path_buf(),
        });
    }

    let helm_repositories = merge_helm_repositories(configured_repositories, legacy_repositories)?;

    let conversion = AppConversion {
        root,
        apps_path,
        upgrade_defaults: &merged_upgrade_defaults,
        common_values,
        applications: &applications,
        projects: &projects,
    };

    let mut selected_projects = BTreeSet::new();
    let mut selected_namespaces = BTreeSet::new();
    for (name, app) in &e2e_apps {
        let (catalog_app, project) = conversion.resolve(name)?;
        for required in &app.requires {
            if !e2e_apps.contains_key(required) {
                return Err(CatalogError::MissingE2eApp {
                    app: name.clone(),
                    required: required.clone(),
                });
            }
        }
        selected_projects.insert(catalog_app.project.clone());
        selected_namespaces.insert(index::destination_namespace(catalog_app, project)?);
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
        .iter_ordered()
        .filter(|project| selected_projects.contains(project.name.as_str()))
        .map(convert::project_spec)
        .collect::<Result<Vec<_>, _>>()?;

    let converted_namespaces = selected_namespaces
        .iter()
        .map(|name| convert::namespace_spec(name, namespaces.get(name)))
        .collect::<Result<Vec<_>, _>>()?;

    let converted_apps = e2e_apps
        .iter()
        .map(|(name, app)| conversion.app_spec(name, app))
        .collect::<Result<Vec<_>, _>>()?;

    Ok(CatalogSuite {
        projects: converted_projects,
        namespaces: converted_namespaces,
        apps: converted_apps,
        helm_repositories,
    })
}

/// Merges inline e2e metadata from the production catalogue into the map
/// loaded from the optional legacy e2e catalogue.
fn merge_inline_e2e(
    e2e_apps: &mut BTreeMap<String, E2eApp>,
    applications: &Indexed<CatalogApplication>,
    apps_path: &Path,
    legacy_path: Option<&Path>,
) -> Result<(), CatalogError> {
    for application in applications.values() {
        let Some(inline) = &application.e2e else {
            continue;
        };
        if e2e_apps.contains_key(&application.name) {
            if let Some(legacy) = legacy_path {
                return Err(CatalogError::DuplicateE2eMetadata {
                    app: application.name.clone(),
                    catalog: apps_path.to_path_buf(),
                    legacy: legacy.to_path_buf(),
                });
            }
            return Err(CatalogError::Duplicate {
                kind: "e2e app",
                name: application.name.clone(),
            });
        }
        e2e_apps.insert(application.name.clone(), inline.clone());
    }
    Ok(())
}

/// Merges legacy e2e upgrade defaults over the configured `[catalog]` base
/// field by field. A missing legacy field keeps the configured value.
fn merge_upgrade_defaults(base: &mut CatalogUpgradeDefaults, legacy: &CatalogUpgradeDefaults) {
    if legacy.timeout_seconds.is_some() {
        base.timeout_seconds = legacy.timeout_seconds;
    }
    if legacy.security_profile.is_some() {
        base.security_profile.clone_from(&legacy.security_profile);
    }
    if legacy.verify_pvc_retention.is_some() {
        base.verify_pvc_retention = legacy.verify_pvc_retention;
    }
}

/// Combines configured and legacy Helm repositories in order. Repository
/// names must be unique across both sources; a duplicate name is rejected
/// even when the URL matches.
fn merge_helm_repositories(
    configured: &[HelmRepository],
    legacy: Vec<CatalogHelmRepository>,
) -> Result<Vec<HelmRepository>, CatalogError> {
    let mut merged = Vec::with_capacity(configured.len() + legacy.len());
    let mut names = BTreeSet::new();
    for repository in configured {
        if !names.insert(repository.name.clone()) {
            return Err(CatalogError::Duplicate {
                kind: "helm repository",
                name: repository.name.clone(),
            });
        }
        merged.push(repository.clone());
    }
    for repository in legacy {
        if !names.insert(repository.name.clone()) {
            return Err(CatalogError::Duplicate {
                kind: "helm repository",
                name: repository.name,
            });
        }
        merged.push(HelmRepository {
            name: repository.name,
            url: repository.url,
        });
    }
    Ok(merged)
}

/// Reads a YAML catalogue file.
pub(super) fn read_yaml<T: DeserializeOwned>(path: &Path) -> Result<T, CatalogError> {
    let source = fs::read_to_string(path).map_err(|source| CatalogError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    yaml_serde::from_str(&source).map_err(|source| CatalogError::Parse {
        path: path.to_path_buf(),
        source,
    })
}
