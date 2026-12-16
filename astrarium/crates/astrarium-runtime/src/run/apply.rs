//! Namespace and `AppProject` resource application.

use std::collections::BTreeSet;

use astrarium_kube::argocd::{app_project, apply_app_project, apply_namespace};
use astrarium_kube::kube::{ApplyOptions, KubeApi};
use astrarium_suite::NamespaceName;
use astrarium_suite::manifest::Manifest;
use astrarium_suite::plan::Plan;

use super::error::RunError;

/// Applies the namespaces and `AppProjects` required by the planned apps.
pub(super) async fn apply_namespaces_and_projects(
    manifest: &Manifest,
    plan: &Plan,
    kube: &dyn KubeApi,
    repository_url: &str,
) -> Result<(), RunError> {
    let argocd_namespace = manifest.argocd.namespace.as_str();
    let mut namespaces = BTreeSet::new();
    let mut projects = BTreeSet::new();
    for planned in &plan.apps {
        let app = manifest
            .app(planned.name.as_str())
            .ok_or_else(|| RunError::MissingApp(planned.name.to_string()))?;
        namespaces.insert(app.namespace.clone());
        let project_name = app.project_name()?;
        projects.insert(project_name.clone());
        if let Some(project) = manifest.project(project_name.as_str()) {
            for destination in &project.destinations {
                if destination.namespace != "*" {
                    namespaces.insert(NamespaceName::new(destination.namespace.clone())?);
                }
            }
        }
    }

    for namespace in namespaces {
        let spec = manifest
            .namespace(namespace.as_str())
            .ok_or_else(|| RunError::MissingNamespace(namespace.to_string()))?;
        apply_namespace(kube, spec, ApplyOptions::default()).await?;
    }

    for project_name in projects {
        let project = manifest
            .project(project_name.as_str())
            .ok_or_else(|| RunError::MissingProject(project_name.clone()))?;
        let resource = app_project(
            project,
            argocd_namespace,
            repository_url,
            &manifest.argocd.server,
        );
        apply_app_project(kube, &resource, ApplyOptions::default()).await?;
    }

    Ok(())
}
