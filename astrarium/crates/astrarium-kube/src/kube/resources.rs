//! The Kubernetes resource type catalogue.

use super::spec::ResourceType;

// Common resource types. Keeping these as constants avoids ad-hoc plural
// guessing at call sites and makes the fakes easy to drive.
/// Kubernetes Namespace.
pub const NAMESPACE: ResourceType = ResourceType {
    group: "",
    version: "v1",
    kind: "Namespace",
    plural: "namespaces",
    namespaced: false,
};
/// Kubernetes Pod.
pub const POD: ResourceType = ResourceType {
    group: "",
    version: "v1",
    kind: "Pod",
    plural: "pods",
    namespaced: true,
};
/// Kubernetes Event.
pub const EVENT: ResourceType = ResourceType {
    group: "",
    version: "v1",
    kind: "Event",
    plural: "events",
    namespaced: true,
};
/// Kubernetes Service.
pub const SERVICE: ResourceType = ResourceType {
    group: "",
    version: "v1",
    kind: "Service",
    plural: "services",
    namespaced: true,
};
/// Kubernetes `ConfigMap`.
pub const CONFIG_MAP: ResourceType = ResourceType {
    group: "",
    version: "v1",
    kind: "ConfigMap",
    plural: "configmaps",
    namespaced: true,
};
/// Kubernetes Secret.
pub const SECRET: ResourceType = ResourceType {
    group: "",
    version: "v1",
    kind: "Secret",
    plural: "secrets",
    namespaced: true,
};
/// Kubernetes `PersistentVolumeClaim`.
pub const PERSISTENT_VOLUME_CLAIM: ResourceType = ResourceType {
    group: "",
    version: "v1",
    kind: "PersistentVolumeClaim",
    plural: "persistentvolumeclaims",
    namespaced: true,
};
/// Kubernetes `ServiceAccount`.
pub const SERVICE_ACCOUNT: ResourceType = ResourceType {
    group: "",
    version: "v1",
    kind: "ServiceAccount",
    plural: "serviceaccounts",
    namespaced: true,
};
/// Kubernetes Deployment.
pub const DEPLOYMENT: ResourceType = ResourceType {
    group: "apps",
    version: "v1",
    kind: "Deployment",
    plural: "deployments",
    namespaced: true,
};
/// Kubernetes `StatefulSet`.
pub const STATEFUL_SET: ResourceType = ResourceType {
    group: "apps",
    version: "v1",
    kind: "StatefulSet",
    plural: "statefulsets",
    namespaced: true,
};
/// Kubernetes `DaemonSet`.
pub const DAEMON_SET: ResourceType = ResourceType {
    group: "apps",
    version: "v1",
    kind: "DaemonSet",
    plural: "daemonsets",
    namespaced: true,
};
/// Kubernetes Job.
pub const JOB: ResourceType = ResourceType {
    group: "batch",
    version: "v1",
    kind: "Job",
    plural: "jobs",
    namespaced: true,
};
/// Kubernetes `CronJob`.
pub const CRON_JOB: ResourceType = ResourceType {
    group: "batch",
    version: "v1",
    kind: "CronJob",
    plural: "cronjobs",
    namespaced: true,
};
/// Kubernetes `NetworkPolicy`.
pub const NETWORK_POLICY: ResourceType = ResourceType {
    group: "networking.k8s.io",
    version: "v1",
    kind: "NetworkPolicy",
    plural: "networkpolicies",
    namespaced: true,
};
/// Kubernetes Ingress.
pub const INGRESS: ResourceType = ResourceType {
    group: "networking.k8s.io",
    version: "v1",
    kind: "Ingress",
    plural: "ingresses",
    namespaced: true,
};
/// Kubernetes `CustomResourceDefinition`.
pub const CUSTOM_RESOURCE_DEFINITION: ResourceType = ResourceType {
    group: "apiextensions.k8s.io",
    version: "v1",
    kind: "CustomResourceDefinition",
    plural: "customresourcedefinitions",
    namespaced: false,
};
/// Kubernetes `ClusterRole`.
pub const CLUSTER_ROLE: ResourceType = ResourceType {
    group: "rbac.authorization.k8s.io",
    version: "v1",
    kind: "ClusterRole",
    plural: "clusterroles",
    namespaced: false,
};
/// Kubernetes `ClusterRoleBinding`.
pub const CLUSTER_ROLE_BINDING: ResourceType = ResourceType {
    group: "rbac.authorization.k8s.io",
    version: "v1",
    kind: "ClusterRoleBinding",
    plural: "clusterrolebindings",
    namespaced: false,
};
/// Argo CD Application.
pub const APPLICATION: ResourceType = ResourceType {
    group: "argoproj.io",
    version: "v1alpha1",
    kind: "Application",
    plural: "applications",
    namespaced: true,
};
/// Argo CD `AppProject`.
pub const APP_PROJECT: ResourceType = ResourceType {
    group: "argoproj.io",
    version: "v1alpha1",
    kind: "AppProject",
    plural: "appprojects",
    namespaced: true,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_version_formats_core_and_grouped_resources() {
        assert_eq!(POD.api_version(), "v1");
        assert_eq!(DEPLOYMENT.api_version(), "apps/v1");
        assert_eq!(APPLICATION.api_version(), "argoproj.io/v1alpha1");
    }

    #[test]
    fn plural_is_explicit() {
        assert_eq!(INGRESS.api_resource().plural, "ingresses");
        assert_eq!(
            CUSTOM_RESOURCE_DEFINITION.api_resource().plural,
            "customresourcedefinitions"
        );
    }
}
