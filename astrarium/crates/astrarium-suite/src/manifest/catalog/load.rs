//! Loading and conversion orchestration for the catalogue adapter.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::de::DeserializeOwned;

use super::CatalogError;
use super::config::CatalogUpgradeDefaults;
use super::convert;
use super::convert::AppConversion;
use super::index;
use super::index::{CatalogSuite, Indexed};
use super::model::{
    CatalogApplication, CatalogHelmRepository, E2eApp, E2eCatalog, E2eFile, ValuesCatalog,
};
use crate::manifest::{self, HelmRepository};

/// Reads the production catalogue plus chart-local or legacy e2e metadata and
/// converts the selected test subset to native manifest values.
///
/// `[catalog]` must set exactly one of `e2e` (a legacy central metadata file)
/// or `e2e_file` (a path relative to each application's source directory).
/// Applications with an entry in their source directory's e2e file are opted
/// in; missing files or entries leave an Application out of the suite. An
/// empty opted-in set is an error rather than a silently empty suite.
pub(in crate::manifest) fn load(
    root: &Path,
    apps_path: &Path,
    e2e_path: Option<&Path>,
    e2e_file: Option<&Path>,
    common_values: Option<&Path>,
    upgrade_defaults: &CatalogUpgradeDefaults,
    configured_repositories: &[HelmRepository],
) -> Result<CatalogSuite, CatalogError> {
    match (e2e_path, e2e_file) {
        (Some(_), Some(_)) => return Err(CatalogError::ConflictingE2eSource),
        (None, None) => return Err(CatalogError::MissingE2eSource),
        (Some(_), None) => {}
        (None, Some(path)) => validate_e2e_file_path(path)?,
    }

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

    if let Some(e2e_file) = e2e_file {
        load_e2e_files(root, e2e_file, &applications, &mut e2e_apps)?;
    }

    for (name, app) in &e2e_apps {
        validate_extra_manifests(name, &app.extra_manifests)?;
    }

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

/// Validates extra manifest paths as clean repository-relative paths.
///
/// The list is retained metadata only; validation still rejects empty,
/// absolute, parent-escaping or non-normalized entries for every e2e app.
fn validate_extra_manifests(app: &str, manifests: &[PathBuf]) -> Result<(), CatalogError> {
    for path in manifests {
        let normalized = manifest::normalize_lexically(path);
        let valid = !path.as_os_str().is_empty()
            && !path.is_absolute()
            && normalized.as_os_str() == path.as_os_str()
            && path
                .components()
                .all(|component| matches!(component, Component::Normal(_)));
        if !valid {
            return Err(CatalogError::InvalidExtraManifest {
                app: app.to_owned(),
                path: path.clone(),
            });
        }
    }
    Ok(())
}

/// Validates that `[catalog].e2e_file` is a safe source-relative path.
fn validate_e2e_file_path(path: &Path) -> Result<(), CatalogError> {
    let has_unsafe_component = path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        });
    if path.as_os_str().is_empty() || has_unsafe_component {
        return Err(CatalogError::InvalidE2eFilePath {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

/// Loads chart-local e2e metadata files for every expanded Application.
///
/// Each unique normalized source directory is read at most once. A missing
/// file or a missing Application entry means that Application is not opted in.
/// Every key in a file must name an Application that uses that source
/// directory; files under source directories no catalogue Application
/// references are never read.
fn load_e2e_files(
    root: &Path,
    e2e_file: &Path,
    applications: &Indexed<CatalogApplication>,
    e2e_apps: &mut BTreeMap<String, E2eApp>,
) -> Result<(), CatalogError> {
    let mut by_source: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
    for application in applications.values() {
        let source = normalized_source_path(application)?;
        by_source
            .entry(source)
            .or_default()
            .insert(application.name.clone());
    }

    for (source, names) in by_source {
        let file_path = root.join(&source).join(e2e_file);
        let source_text = match fs::read_to_string(&file_path) {
            Ok(source_text) => source_text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(source) => {
                return Err(CatalogError::Read {
                    path: file_path,
                    source,
                });
            }
        };
        let file: E2eFile =
            yaml_serde::from_str(&source_text).map_err(|source| CatalogError::Parse {
                path: file_path.clone(),
                source,
            })?;
        for (app, metadata) in file.applications {
            if !names.contains(&app) {
                return Err(CatalogError::UnknownE2eApplication {
                    app,
                    path: file_path,
                });
            }
            if e2e_apps.insert(app.clone(), metadata).is_some() {
                return Err(CatalogError::Duplicate {
                    kind: "e2e app",
                    name: app,
                });
            }
        }
    }
    Ok(())
}

/// Normalizes an application's source path for locating its e2e file.
fn normalized_source_path(application: &CatalogApplication) -> Result<PathBuf, CatalogError> {
    let path = Path::new(&application.source.path);
    if path.is_absolute() || path.as_os_str().is_empty() {
        return Err(CatalogError::PathEscape {
            path: path.to_path_buf(),
        });
    }
    let normalized = manifest::normalize_lexically(path);
    if normalized.as_os_str().is_empty() {
        return Err(CatalogError::PathEscape {
            path: path.to_path_buf(),
        });
    }
    Ok(normalized)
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
