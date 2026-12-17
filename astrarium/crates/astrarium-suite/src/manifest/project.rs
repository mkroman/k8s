//! Argo CD projects, resource kinds and namespaces.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{NamespaceName, ProjectName};

/// An Argo CD `AppProject`.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectSpec {
    /// The project name.
    pub name: ProjectName,
    /// A human-readable description.
    pub description: Option<String>,
    /// Allowed source repositories. Defaults to every repository. Astrarium
    /// appends its local chart repository unless the list contains `"*"`.
    #[serde(default = "default_source_repositories")]
    pub source_repositories: Vec<String>,
    /// Allowed destinations.
    #[serde(default)]
    pub destinations: Vec<ProjectDestination>,
    /// Cluster-scoped resources the project may manage. Empty denies all.
    #[serde(default)]
    pub cluster_resource_whitelist: Vec<ResourceKind>,
    /// Cluster-scoped resources the project may not manage.
    #[serde(default)]
    pub cluster_resource_blacklist: Vec<ResourceKind>,
    /// Namespaced resources the project may manage. When omitted, Argo CD's
    /// default (allow all namespaced resources) applies.
    pub namespace_resource_whitelist: Option<Vec<ResourceKind>>,
    /// Namespaced resources the project may not manage.
    pub namespace_resource_blacklist: Option<Vec<ResourceKind>>,
}

/// An Argo CD project destination.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectDestination {
    /// The API server URL. Defaults to the in-cluster server.
    pub server: Option<String>,
    /// The cluster name. Mutually exclusive with `server`.
    pub name: Option<String>,
    /// The destination namespace, or `*`.
    pub namespace: String,
}

/// A Kubernetes group/kind pair.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceKind {
    /// The API group. The core group is the empty string.
    #[serde(default)]
    pub group: String,
    /// The kind.
    pub kind: String,
}

/// A Kubernetes namespace created before applications.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NamespaceSpec {
    /// The namespace name.
    pub name: NamespaceName,
    /// Labels applied with server-side apply.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// Annotations applied with server-side apply.
    #[serde(default)]
    pub annotations: BTreeMap<String, String>,
}

fn default_source_repositories() -> Vec<String> {
    vec!["*".to_owned()]
}

#[cfg(test)]
mod tests {
    use super::super::Manifest;
    use super::super::test_support;

    #[test]
    fn projects_default_to_every_source_and_no_cluster_blacklist() {
        let dir = tempfile::tempdir().expect("create temporary directory");
        let source = test_support::base_manifest("").replace("source_repositories = [\"*\"]\n", "");
        let manifest =
            Manifest::from_toml_str(&source, dir.path()).expect("create temporary directory");
        assert_eq!(manifest.projects[0].source_repositories, vec!["*"]);
        assert!(manifest.projects[0].cluster_resource_blacklist.is_empty());
    }

    #[test]
    fn project_cluster_blacklist_round_trips() {
        let dir = tempfile::tempdir().expect("create temporary directory");
        let source = test_support::base_manifest("").replace(
            "source_repositories = [\"*\"]\n",
            "cluster_resource_blacklist = [{ group = \"\", kind = \"Namespace\" }]\n",
        );
        let manifest = Manifest::from_toml_str(&source, dir.path()).expect("parse manifest");
        assert_eq!(manifest.projects[0].cluster_resource_blacklist.len(), 1);
        let serialized = toml::to_string(&manifest.projects[0]).expect("serialize TOML");
        assert!(serialized.contains("cluster_resource_blacklist"));
        assert!(serialized.contains("Namespace"));
    }
}
