//! Conversion of production applications and e2e metadata into app specs.

use std::collections::BTreeMap;
use std::path::Path;

use super::super::CatalogError;
use super::super::config::CatalogUpgradeDefaults;
use super::super::index;
use super::super::index::{Indexed, ProjectIndex};
use super::super::model::{CatalogApplication, CatalogProject, E2eApp};
use super::e2e;
use super::source;
use super::sync_policy;
use super::upgrade;
use crate::manifest::{AppSpec, HelmOptions, KustomizeOptions, RendererKind};
use crate::{AppName, NamespaceName, ProjectName};

/// Shared conversion inputs for the e2e-selected catalogue applications.
pub(in crate::manifest::catalog) struct AppConversion<'catalog> {
    /// Repository root that application sources are resolved against.
    pub(in crate::manifest::catalog) root: &'catalog Path,
    /// Production catalogue path used in missing-application errors.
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
    /// catalogue does not declare `name`, and [`CatalogError::MissingProject`]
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
        let (application, project) = self.resolve(name)?;
        let namespace = index::destination_namespace(application, project)?;
        let source = source::resolve_source(self.root, application, name)?;
        if source.renderer == RendererKind::Kustomize && e2e.upgrade.is_some() {
            return Err(CatalogError::UpgradeNotHelm {
                app: name.to_owned(),
            });
        }

        Ok(AppSpec {
            name: AppName::new(name)?,
            namespace: NamespaceName::new(namespace)?,
            project: Some(ProjectName::new(application.project.clone())?),
            source: source.source,
            watch: source.watch,
            renderer: source.renderer,
            values: source.values,
            common_values: self.common_values.map(Path::to_path_buf),
            inline_values: BTreeMap::new(),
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
            helm: HelmOptions::default(),
            kustomize: KustomizeOptions::default(),
        })
    }
}
