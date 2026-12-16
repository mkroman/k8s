//! Conversion of e2e resource, monitoring and probe metadata.

use super::super::CatalogError;
use super::super::model::{
    CatalogPrometheusTargets, CatalogResourceRef, CatalogStaleProbeResources,
};
use crate::NamespaceName;
use crate::manifest::{PrometheusTargets, ResourceRef, StaleProbeResources};

pub(super) fn resource_ref(resource: &CatalogResourceRef) -> Result<ResourceRef, CatalogError> {
    Ok(ResourceRef {
        api_version: resource.api_version.clone(),
        kind: resource.kind.clone(),
        namespace: resource
            .namespace
            .as_deref()
            .map(NamespaceName::new)
            .transpose()?,
        name: resource.name.clone(),
    })
}

pub(super) fn prometheus_targets(
    targets: &CatalogPrometheusTargets,
) -> Result<PrometheusTargets, CatalogError> {
    Ok(PrometheusTargets {
        namespace: NamespaceName::new(targets.namespace.clone())?,
        service: targets.service.clone(),
        port: targets.port,
        jobs: targets.jobs.clone(),
    })
}

pub(super) fn stale_probe_resources(
    stale: &CatalogStaleProbeResources,
) -> Result<StaleProbeResources, CatalogError> {
    Ok(StaleProbeResources {
        namespace: NamespaceName::new(stale.namespace.clone())?,
        resource_names: stale.resource_names.clone(),
        pod_label_selectors: stale.pod_label_selectors.clone(),
    })
}
