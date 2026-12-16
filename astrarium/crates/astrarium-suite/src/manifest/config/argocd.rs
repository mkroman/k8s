//! Argo CD installation and project settings.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{HumanDuration, NamespaceName};

/// Argo CD installation and project settings.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArgoCdConfig {
    /// The Kustomize directory that installs the Argo CD controller and repo
    /// server.
    #[serde(default = "default_argocd_install")]
    pub install: PathBuf,
    /// The namespace Argo CD runs in.
    #[serde(default = "default_argocd_namespace")]
    pub namespace: NamespaceName,
    /// The `AppProject` that owns the child Applications.
    #[serde(default = "default_argocd_project")]
    pub project: String,
    /// A stable name used for the local chart repository and Argo CD labels.
    #[serde(default = "default_repo_name")]
    pub repo_name: String,
    /// The in-cluster Kubernetes API server.
    #[serde(default = "default_argocd_server")]
    pub server: String,
    /// How long to wait for the Argo CD control plane.
    #[serde(default = "default_argocd_wait")]
    pub wait_timeout: HumanDuration,
}

fn default_argocd_install() -> PathBuf {
    PathBuf::from("hack/e2e/argocd")
}

fn default_argocd_namespace() -> NamespaceName {
    NamespaceName::new("argocd").unwrap_or_else(|_| unreachable!("argocd is a static namespace"))
}

fn default_argocd_project() -> String {
    "astrarium".to_owned()
}

fn default_repo_name() -> String {
    "astrarium".to_owned()
}

fn default_argocd_server() -> String {
    "https://kubernetes.default.svc".to_owned()
}

const fn default_argocd_wait() -> HumanDuration {
    HumanDuration::new(std::time::Duration::from_secs(600))
}

impl Default for ArgoCdConfig {
    fn default() -> Self {
        Self {
            install: default_argocd_install(),
            namespace: default_argocd_namespace(),
            project: default_argocd_project(),
            repo_name: default_repo_name(),
            server: default_argocd_server(),
            wait_timeout: default_argocd_wait(),
        }
    }
}
