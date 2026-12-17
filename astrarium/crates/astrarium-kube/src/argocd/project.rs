//! Argo CD `AppProject` builders.

use astrarium_suite::manifest::{ProjectSpec, ResourceKind as ManifestResourceKind};

use super::resources::{AppProject, AppProjectSpec, ApplicationDestination, ResourceKind};

impl AppProjectSpec {
    /// Converts a native project definition, defaulting destinations without a
    /// server or cluster name to the in-cluster API server.
    #[must_use]
    pub fn from_project(project: &ProjectSpec) -> Self {
        Self {
            description: project.description.clone(),
            source_repos: project.source_repositories.clone(),
            destinations: project
                .destinations
                .iter()
                .map(|destination| ApplicationDestination {
                    server: destination.server.clone(),
                    name: destination.name.clone(),
                    namespace: destination.namespace.clone(),
                })
                .collect(),
            cluster_resource_whitelist: resource_kinds(&project.cluster_resource_whitelist),
            cluster_resource_blacklist: resource_kinds(&project.cluster_resource_blacklist),
            namespace_resource_whitelist: project
                .namespace_resource_whitelist
                .as_ref()
                .map(|kinds| resource_kinds(kinds)),
            namespace_resource_blacklist: project
                .namespace_resource_blacklist
                .as_ref()
                .map(|kinds| resource_kinds(kinds)),
        }
    }

    /// Adds the in-cluster server and cluster name to destinations that have
    /// neither.
    #[must_use]
    pub fn with_destination_server(mut self, server: &str) -> Self {
        for destination in &mut self.destinations {
            if destination.server.is_none() && destination.name.is_none() {
                destination.server = Some(server.to_owned());
                destination.name = Some("in-cluster".to_owned());
            }
        }
        self
    }

    /// Adds the local chart repository to `sourceRepos` if it is not already
    /// allowed.
    #[must_use]
    pub fn with_chart_repository(mut self, repository_url: &str) -> Self {
        if !self
            .source_repos
            .iter()
            .any(|source| source == repository_url)
        {
            self.source_repos.push(repository_url.to_owned());
        }
        self
    }
}

impl From<&ProjectSpec> for AppProjectSpec {
    fn from(project: &ProjectSpec) -> Self {
        Self::from_project(project)
    }
}

fn resource_kinds(kinds: &[ManifestResourceKind]) -> Vec<ResourceKind> {
    kinds
        .iter()
        .map(|resource| ResourceKind {
            group: resource.group.clone(),
            kind: resource.kind.clone(),
        })
        .collect()
}

/// Builds an `AppProject` in the Argo CD namespace.
///
/// The local chart repository is always added to `sourceRepos`; the manifest's
/// declarations are preserved in order.
#[must_use]
pub fn app_project(
    project: &ProjectSpec,
    argocd_namespace: &str,
    chart_repository_url: &str,
    destination_server: &str,
) -> AppProject {
    let spec = AppProjectSpec::from_project(project)
        .with_destination_server(destination_server)
        .with_chart_repository(chart_repository_url);
    let mut resource = AppProject::new(project.name.as_str(), spec);
    resource.metadata.namespace = Some(argocd_namespace.to_owned());
    resource
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use astrarium_suite::manifest::Manifest;

    use super::*;
    use crate::argocd::DEFAULT_DESTINATION_SERVER;

    const MANIFEST: &str = r#"
[project]
name = "suite"
root = "."

[telemetry]
enabled = false

[registry]
enabled = false
mirrors = []

[[projects]]
name = "demo"
description = "Demo project"
source_repositories = ["*"]
destinations = [{ namespace = "demo" }]
namespace_resource_whitelist = []
"#;

    fn fixture() -> Manifest {
        Manifest::from_toml_str(MANIFEST, Path::new(".")).expect("manifest")
    }

    #[test]
    fn project_serialization_snapshot() {
        let manifest = fixture();
        let project = manifest.project("demo").expect("project");
        let resource = app_project(
            project,
            "argocd",
            "http://127.0.0.1:1234",
            DEFAULT_DESTINATION_SERVER,
        );
        let value = serde_json::to_value(&resource).expect("JSON");
        insta::assert_json_snapshot!("project_serialization", value);
    }

    #[test]
    fn explicit_empty_namespace_whitelist_is_preserved() {
        let manifest = fixture();
        let project = manifest.project("demo").expect("project");
        let converted = AppProjectSpec::from_project(project);
        assert_eq!(converted.namespace_resource_whitelist, Some(Vec::new()));
        assert!(converted.namespace_resource_blacklist.is_none());

        let value = serde_json::to_value(&converted).expect("JSON");
        assert_eq!(value["namespaceResourceWhitelist"], json!([]));
        assert!(value.get("namespaceResourceBlacklist").is_none());
        assert_eq!(value["clusterResourceWhitelist"], json!([]));
    }

    #[test]
    fn project_destinations_default_to_the_in_cluster_server() {
        let manifest = fixture();
        let project = manifest.project("demo").expect("project");
        let converted = AppProjectSpec::from_project(project)
            .with_destination_server(DEFAULT_DESTINATION_SERVER)
            .with_chart_repository("http://127.0.0.1:1234");
        assert_eq!(
            converted.destinations[0].server.as_deref(),
            Some(DEFAULT_DESTINATION_SERVER)
        );
        assert_eq!(
            converted.destinations[0].name.as_deref(),
            Some("in-cluster")
        );
        assert_eq!(
            converted.source_repos,
            vec!["*".to_owned(), "http://127.0.0.1:1234".to_owned()]
        );

        // The chart repository is not added twice.
        let again = converted.with_chart_repository("http://127.0.0.1:1234");
        assert_eq!(
            again
                .source_repos
                .iter()
                .filter(|source| source.as_str() == "http://127.0.0.1:1234")
                .count(),
            1
        );
    }
}
