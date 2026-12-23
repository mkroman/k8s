//! Conversion of production applications and e2e metadata into app specs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::super::CatalogError;
use super::super::index;
use super::super::index::{Indexed, ProjectIndex};
use super::super::model::{CatalogApplication, CatalogProject, CatalogUpgradeDefaults, E2eApp};
use super::e2e;
use super::source;
use super::sync_policy;
use super::upgrade;
use crate::manifest;
use crate::manifest::{
    AppSpec, HelmOptions, KustomizeOptions, PrometheusTargets, ResourceRef, StaleProbeResources,
    SyncPolicySpec, UpgradeSpec,
};
use crate::{AppName, NamespaceName, ProjectName};

/// Catalog-derived application fields, before filesystem resolution.
///
/// Both the live adapter and semantic change snapshots convert through this
/// type so they agree on defaults, validation and canonical names.
pub(in crate::manifest::catalog) struct CatalogApp {
    /// Application name.
    pub(in crate::manifest::catalog) name: AppName,
    /// Effective destination namespace.
    pub(in crate::manifest::catalog) namespace: NamespaceName,
    /// Owning project.
    pub(in crate::manifest::catalog) project: ProjectName,
    /// Normalized catalog source path, before kind overlay resolution.
    pub(in crate::manifest::catalog) source: PathBuf,
    /// Catalog-declared Helm value files in merge order.
    pub(in crate::manifest::catalog) values: Vec<PathBuf>,
    /// Shared Helm values file.
    pub(in crate::manifest::catalog) common_values: Option<PathBuf>,
    /// Prerequisites.
    pub(in crate::manifest::catalog) requires: Vec<AppName>,
    /// Optional upgrade test.
    pub(in crate::manifest::catalog) upgrade: Option<UpgradeSpec>,
    /// Cold-image probe requirement.
    pub(in crate::manifest::catalog) requires_fresh_image: bool,
    /// Containerd configuration requirement.
    pub(in crate::manifest::catalog) requires_containerd_config: bool,
    /// Cold-image stale probe resources.
    pub(in crate::manifest::catalog) stale_probe_resources: Option<StaleProbeResources>,
    /// Required resources.
    pub(in crate::manifest::catalog) resources: Vec<ResourceRef>,
    /// Prometheus targets.
    pub(in crate::manifest::catalog) prometheus_targets: Option<PrometheusTargets>,
    /// Per-app timeout override.
    pub(in crate::manifest::catalog) timeout_seconds: Option<u64>,
    /// Effective Argo CD sync policy.
    pub(in crate::manifest::catalog) sync_policy: SyncPolicySpec,
    /// Application annotations.
    pub(in crate::manifest::catalog) annotations: BTreeMap<String, String>,
}

/// Shared conversion inputs for the e2e-selected catalog applications.
pub(in crate::manifest::catalog) struct AppConversion<'catalog> {
    /// Repository root that application sources are resolved against.
    pub(in crate::manifest::catalog) root: &'catalog Path,
    /// Production catalog path used in missing-application errors.
    pub(in crate::manifest::catalog) apps_path: &'catalog Path,
    /// Defaults inherited by application upgrade tests.
    pub(in crate::manifest::catalog) upgrade_defaults: &'catalog CatalogUpgradeDefaults,
    /// Helm values file shared by every converted application.
    pub(in crate::manifest::catalog) common_values: Option<&'catalog Path>,
    /// Indexed production applications, including applicationSet elements.
    pub(in crate::manifest::catalog) applications: &'catalog Indexed<CatalogApplication>,
    /// Indexed production projects referenced by the applications.
    pub(in crate::manifest::catalog) projects: &'catalog ProjectIndex,
}

impl AppConversion<'_> {
    /// Looks up the production application and project for `name`.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError::MissingApplication`] when the production
    /// catalog does not declare `name`, and [`CatalogError::MissingProject`]
    /// when the application references an undeclared project.
    pub(in crate::manifest::catalog) fn resolve(
        &self,
        name: &str,
    ) -> Result<(&CatalogApplication, &CatalogProject), CatalogError> {
        let application =
            self.applications
                .get(name)
                .ok_or_else(|| CatalogError::MissingApplication {
                    app: name.to_owned(),
                    catalog: self.apps_path.to_path_buf(),
                })?;
        let project = self.projects.get(&application.project).ok_or_else(|| {
            CatalogError::MissingProject {
                app: name.to_owned(),
                project: application.project.clone(),
            }
        })?;
        Ok((application, project))
    }

    /// Converts one e2e-selected production application into catalog-derived
    /// fields without reading the filesystem.
    ///
    /// # Errors
    ///
    /// Returns a [`CatalogError`] when the application or project is missing,
    /// the destination namespace or an identifier is invalid, or the upgrade
    /// profile is invalid.
    pub(in crate::manifest::catalog) fn catalog_app(
        &self,
        name: &str,
        e2e: &E2eApp,
    ) -> Result<CatalogApp, CatalogError> {
        let (application, project) = self.resolve(name)?;
        let namespace = index::destination_namespace(application, project)?;

        Ok(CatalogApp {
            name: AppName::new(name)?,
            namespace: NamespaceName::new(namespace)?,
            project: ProjectName::new(application.project.clone())?,
            source: manifest::normalize_lexically(Path::new(&application.source.path)),
            values: source::catalog_values(application),
            common_values: self.common_values.map(Path::to_path_buf),
            requires: e2e
                .requires
                .iter()
                .map(|required| AppName::new(required.clone()))
                .collect::<Result<_, _>>()?,
            upgrade: e2e
                .upgrade
                .as_ref()
                .map(|spec| upgrade::upgrade_spec(name, spec, self.upgrade_defaults))
                .transpose()?,
            requires_fresh_image: e2e.requires_fresh_image,
            requires_containerd_config: e2e.requires_containerd_config,
            stale_probe_resources: e2e
                .stale_probe_resources
                .as_ref()
                .map(e2e::stale_probe_resources)
                .transpose()?,
            resources: e2e
                .resources
                .iter()
                .map(e2e::resource_ref)
                .collect::<Result<_, _>>()?,
            prometheus_targets: e2e
                .prometheus_targets
                .as_ref()
                .map(e2e::prometheus_targets)
                .transpose()?,
            timeout_seconds: e2e.timeout_seconds,
            sync_policy: sync_policy::sync_policy(application, e2e.retry_limit),
            annotations: application.annotations.clone(),
        })
    }

    /// Converts one e2e-selected production application into an [`AppSpec`].
    ///
    /// # Errors
    ///
    /// Returns a [`CatalogError`] when the application or project is missing,
    /// the destination namespace or an identifier is invalid, the source path
    /// escapes the root or is missing, the renderer is unknown, or the upgrade
    /// profile is invalid.
    pub(in crate::manifest::catalog) fn app_spec(
        &self,
        name: &str,
        e2e: &E2eApp,
    ) -> Result<AppSpec, CatalogError> {
        let catalog = self.catalog_app(name, e2e)?;
        let (application, _) = self.resolve(name)?;
        let source = source::resolve_source(self.root, application, name)?;

        Ok(AppSpec {
            name: catalog.name,
            namespace: catalog.namespace,
            project: Some(catalog.project),
            source: source.source,
            watch: source.watch,
            renderer: source.renderer,
            values: source.values,
            common_values: catalog.common_values,
            inline_values: BTreeMap::new(),
            requires: catalog.requires,
            upgrade: catalog.upgrade,
            requires_fresh_image: catalog.requires_fresh_image,
            requires_containerd_config: catalog.requires_containerd_config,
            stale_probe_resources: catalog.stale_probe_resources,
            resources: catalog.resources,
            prometheus_targets: catalog.prometheus_targets,
            timeout_seconds: catalog.timeout_seconds,
            sync_policy: catalog.sync_policy,
            annotations: catalog.annotations,
            helm: HelmOptions::default(),
            kustomize: KustomizeOptions::default(),
        })
    }
}
