//! Kubernetes resource scope resolution for `AppProject` admission.
//!
//! Built-in API groups have known cluster-scoped kinds; every other kind in a
//! built-in group is namespaced. Custom resource scopes come from collected
//! `CustomResourceDefinition` documents and a curated fallback map of CRDs
//! whose controllers live outside this repository (for example cert-manager,
//! Sealed Secrets, 1Password and Traefik). An unknown custom group/kind is
//! reported by the policy instead of guessing.

use std::collections::BTreeMap;

use serde_json::Value;

/// Whether a Kubernetes resource is cluster-scoped or namespaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResourceScope {
    /// Resources without a namespace.
    Cluster,
    /// Resources living in a namespace.
    Namespaced,
}

/// Resolves `(group, kind)` pairs to their Kubernetes scope.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScopeResolver {
    custom: BTreeMap<String, BTreeMap<String, ResourceScope>>,
}

impl ScopeResolver {
    /// Creates a resolver seeded with the curated external CRD scope map.
    #[must_use]
    pub(crate) fn new() -> Self {
        let mut resolver = Self::default();
        for (group, kind, scope) in KNOWN_CUSTOM_SCOPES {
            resolver.insert(group, kind, *scope);
        }
        resolver
    }

    /// Inserts or overrides the scope for one custom group/kind.
    pub(crate) fn insert(&mut self, group: &str, kind: &str, scope: ResourceScope) {
        self.custom
            .entry(group.to_owned())
            .or_default()
            .insert(kind.to_owned(), scope);
    }

    /// Inserts the scope declared by a `CustomResourceDefinition` document.
    pub(crate) fn insert_document(&mut self, document: &Value) {
        let Some(crd) = parse_crd_document(document) else {
            return;
        };
        self.insert(&crd.group, &crd.kind, crd.scope);
    }

    /// Resolves the scope for `group` and `kind`, or `None` when a custom kind
    /// has no known CRD or explicit scope entry.
    #[must_use]
    pub(crate) fn resolve(&self, group: &str, kind: &str) -> Option<ResourceScope> {
        if is_builtin_group(group) {
            return Some(if is_cluster_scoped_builtin(group, kind) {
                ResourceScope::Cluster
            } else {
                ResourceScope::Namespaced
            });
        }
        self.custom
            .get(group)
            .and_then(|kinds| kinds.get(kind))
            .copied()
    }
}

struct CrdDocument {
    group: String,
    kind: String,
    scope: ResourceScope,
}

fn parse_crd_document(document: &Value) -> Option<CrdDocument> {
    if document.get("kind").and_then(Value::as_str) != Some("CustomResourceDefinition") {
        return None;
    }
    let spec = document.get("spec")?.as_object()?;
    let group = spec.get("group")?.as_str()?.to_owned();
    let kind = spec.get("names")?.get("kind")?.as_str()?.to_owned();
    let scope = match spec.get("scope")?.as_str()? {
        "Cluster" => ResourceScope::Cluster,
        "Namespaced" => ResourceScope::Namespaced,
        _ => return None,
    };
    Some(CrdDocument { group, kind, scope })
}

fn is_builtin_group(group: &str) -> bool {
    matches!(
        group,
        "" | "admissionregistration.k8s.io"
            | "apiextensions.k8s.io"
            | "apiregistration.k8s.io"
            | "apps"
            | "authentication.k8s.io"
            | "authorization.k8s.io"
            | "autoscaling"
            | "batch"
            | "certificates.k8s.io"
            | "coordination.k8s.io"
            | "discovery.k8s.io"
            | "events.k8s.io"
            | "flowcontrol.apiserver.k8s.io"
            | "internal.apiserver.k8s.io"
            | "networking.k8s.io"
            | "node.k8s.io"
            | "policy"
            | "rbac.authorization.k8s.io"
            | "resource.k8s.io"
            | "scheduling.k8s.io"
            | "settings.k8s.io"
            | "storage.k8s.io"
            | "storagemigration.k8s.io"
    )
}

fn is_cluster_scoped_builtin(group: &str, kind: &str) -> bool {
    matches!(
        (group, kind),
        (
            "" | "core",
            "Namespace" | "Node" | "PersistentVolume" | "ComponentStatus"
        ) | ("apiextensions.k8s.io", "CustomResourceDefinition")
            | (
                "admissionregistration.k8s.io",
                "MutatingWebhookConfiguration"
                    | "ValidatingWebhookConfiguration"
                    | "ValidatingAdmissionPolicy"
                    | "ValidatingAdmissionPolicyBinding"
                    | "MutatingAdmissionPolicy"
                    | "MutatingAdmissionPolicyBinding"
            )
            | (
                "rbac.authorization.k8s.io",
                "ClusterRole" | "ClusterRoleBinding"
            )
            | (
                "storage.k8s.io",
                "StorageClass"
                    | "CSIDriver"
                    | "CSINode"
                    | "VolumeAttachment"
                    | "VolumeAttributesClass"
            )
            | ("scheduling.k8s.io", "PriorityClass")
            | ("node.k8s.io", "RuntimeClass")
            | (
                "networking.k8s.io",
                "IngressClass" | "IPAddress" | "ServiceCIDR"
            )
            | (
                "certificates.k8s.io",
                "CertificateSigningRequest" | "ClusterTrustBundle"
            )
            | ("authentication.k8s.io", "TokenReview" | "SelfSubjectReview")
            | (
                "authorization.k8s.io",
                "SubjectAccessReview" | "SelfSubjectAccessReview" | "SelfSubjectRulesReview"
            )
            | ("storagemigration.k8s.io", "StorageVersionMigration")
            | (
                "flowcontrol.apiserver.k8s.io",
                "FlowSchema" | "PriorityLevelConfiguration"
            )
            | ("apiregistration.k8s.io", "APIService")
            | ("policy", "PodSecurityPolicy")
            | ("resource.k8s.io", "DeviceClass" | "ResourceSlice")
    )
}

/// Known scopes for custom resources whose CRDs are not guaranteed to be
/// present in a filtered render.
const KNOWN_CUSTOM_SCOPES: &[(&str, &str, ResourceScope)] = &[
    // Argo CD
    ("argoproj.io", "Application", ResourceScope::Namespaced),
    ("argoproj.io", "ApplicationSet", ResourceScope::Namespaced),
    ("argoproj.io", "AppProject", ResourceScope::Namespaced),
    // cert-manager
    ("cert-manager.io", "Certificate", ResourceScope::Namespaced),
    (
        "cert-manager.io",
        "CertificateRequest",
        ResourceScope::Namespaced,
    ),
    ("cert-manager.io", "Issuer", ResourceScope::Namespaced),
    ("cert-manager.io", "ClusterIssuer", ResourceScope::Cluster),
    // Sealed Secrets
    ("bitnami.com", "SealedSecret", ResourceScope::Namespaced),
    // 1Password Operator
    (
        "onepassword.com",
        "OnePasswordItem",
        ResourceScope::Namespaced,
    ),
    // Traefik
    ("traefik.io", "IngressRoute", ResourceScope::Namespaced),
    ("traefik.io", "IngressRouteTCP", ResourceScope::Namespaced),
    ("traefik.io", "IngressRouteUDP", ResourceScope::Namespaced),
    ("traefik.io", "Middleware", ResourceScope::Namespaced),
    ("traefik.io", "MiddlewareTCP", ResourceScope::Namespaced),
    ("traefik.io", "TLSOption", ResourceScope::Namespaced),
    ("traefik.io", "TLSStore", ResourceScope::Namespaced),
    ("traefik.io", "ServersTransport", ResourceScope::Namespaced),
    ("traefik.io", "TraefikService", ResourceScope::Namespaced),
    // Prometheus Operator
    (
        "monitoring.coreos.com",
        "Alertmanager",
        ResourceScope::Namespaced,
    ),
    (
        "monitoring.coreos.com",
        "AlertmanagerConfig",
        ResourceScope::Namespaced,
    ),
    (
        "monitoring.coreos.com",
        "PodMonitor",
        ResourceScope::Namespaced,
    ),
    ("monitoring.coreos.com", "Probe", ResourceScope::Namespaced),
    (
        "monitoring.coreos.com",
        "Prometheus",
        ResourceScope::Namespaced,
    ),
    (
        "monitoring.coreos.com",
        "PrometheusAgent",
        ResourceScope::Namespaced,
    ),
    (
        "monitoring.coreos.com",
        "PrometheusRule",
        ResourceScope::Namespaced,
    ),
    (
        "monitoring.coreos.com",
        "ScrapeConfig",
        ResourceScope::Namespaced,
    ),
    (
        "monitoring.coreos.com",
        "ServiceMonitor",
        ResourceScope::Namespaced,
    ),
    (
        "monitoring.coreos.com",
        "ThanosRuler",
        ResourceScope::Namespaced,
    ),
    // Node Feature Discovery
    ("nfd.k8s-sigs.io", "NodeFeature", ResourceScope::Namespaced),
    (
        "nfd.k8s-sigs.io",
        "NodeFeatureGroup",
        ResourceScope::Namespaced,
    ),
    ("nfd.k8s-sigs.io", "NodeFeatureRule", ResourceScope::Cluster),
    // CloudNativePG
    ("postgresql.cnpg.io", "Backup", ResourceScope::Namespaced),
    ("postgresql.cnpg.io", "Cluster", ResourceScope::Namespaced),
    (
        "postgresql.cnpg.io",
        "ClusterImageCatalog",
        ResourceScope::Cluster,
    ),
    (
        "postgresql.cnpg.io",
        "ImageCatalog",
        ResourceScope::Namespaced,
    ),
    ("postgresql.cnpg.io", "Pooler", ResourceScope::Namespaced),
    (
        "postgresql.cnpg.io",
        "Publication",
        ResourceScope::Namespaced,
    ),
    (
        "postgresql.cnpg.io",
        "ScheduledBackup",
        ResourceScope::Namespaced,
    ),
    (
        "postgresql.cnpg.io",
        "Subscription",
        ResourceScope::Namespaced,
    ),
    (
        "barmancloud.cnpg.io",
        "ObjectStore",
        ResourceScope::Namespaced,
    ),
    // Gateway API
    (
        "gateway.networking.k8s.io",
        "GatewayClass",
        ResourceScope::Cluster,
    ),
    (
        "gateway.networking.k8s.io",
        "BackendTLSPolicy",
        ResourceScope::Namespaced,
    ),
    (
        "gateway.networking.k8s.io",
        "BackendTrafficPolicy",
        ResourceScope::Namespaced,
    ),
    (
        "gateway.networking.k8s.io",
        "GRPCRoute",
        ResourceScope::Namespaced,
    ),
    (
        "gateway.networking.k8s.io",
        "Gateway",
        ResourceScope::Namespaced,
    ),
    (
        "gateway.networking.k8s.io",
        "HTTPRoute",
        ResourceScope::Namespaced,
    ),
    (
        "gateway.networking.k8s.io",
        "ListenerSet",
        ResourceScope::Namespaced,
    ),
    (
        "gateway.networking.k8s.io",
        "ReferenceGrant",
        ResourceScope::Namespaced,
    ),
    (
        "gateway.networking.k8s.io",
        "TCPRoute",
        ResourceScope::Namespaced,
    ),
    (
        "gateway.networking.k8s.io",
        "TLSRoute",
        ResourceScope::Namespaced,
    ),
    (
        "gateway.networking.k8s.io",
        "UDPRoute",
        ResourceScope::Namespaced,
    ),
    // Longhorn
    ("longhorn.io", "BackingImage", ResourceScope::Namespaced),
    ("longhorn.io", "Backup", ResourceScope::Namespaced),
    ("longhorn.io", "BackupTarget", ResourceScope::Namespaced),
    ("longhorn.io", "BackupVolume", ResourceScope::Namespaced),
    ("longhorn.io", "Engine", ResourceScope::Namespaced),
    ("longhorn.io", "EngineImage", ResourceScope::Namespaced),
    ("longhorn.io", "InstanceManager", ResourceScope::Namespaced),
    ("longhorn.io", "Node", ResourceScope::Namespaced),
    ("longhorn.io", "Replica", ResourceScope::Namespaced),
    ("longhorn.io", "Setting", ResourceScope::Namespaced),
    ("longhorn.io", "Volume", ResourceScope::Namespaced),
];

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{ResourceScope, ScopeResolver};

    fn crd(group: &str, kind: &str, scope: &str) -> serde_json::Value {
        json!({
            "apiVersion": "apiextensions.k8s.io/v1",
            "kind": "CustomResourceDefinition",
            "metadata": {"name": format!("{kind}.{group}")},
            "spec": {
                "group": group,
                "scope": scope,
                "names": {"kind": kind}
            }
        })
    }

    #[test]
    fn resolves_builtin_cluster_and_namespaced_kinds() {
        let resolver = ScopeResolver::new();
        assert_eq!(
            resolver.resolve("", "Namespace"),
            Some(ResourceScope::Cluster)
        );
        assert_eq!(
            resolver.resolve("rbac.authorization.k8s.io", "ClusterRole"),
            Some(ResourceScope::Cluster)
        );
        assert_eq!(
            resolver.resolve("apps", "Deployment"),
            Some(ResourceScope::Namespaced)
        );
        assert_eq!(
            resolver.resolve("networking.k8s.io", "ServiceCIDR"),
            Some(ResourceScope::Cluster)
        );
        assert_eq!(
            resolver.resolve("networking.k8s.io", "IPAddress"),
            Some(ResourceScope::Cluster)
        );
        assert_eq!(
            resolver.resolve("storagemigration.k8s.io", "StorageVersionMigration"),
            Some(ResourceScope::Cluster)
        );
        assert_eq!(
            resolver.resolve("authentication.k8s.io", "TokenReview"),
            Some(ResourceScope::Cluster)
        );
        assert_eq!(
            resolver.resolve("authorization.k8s.io", "LocalSubjectAccessReview"),
            Some(ResourceScope::Namespaced)
        );
        assert_eq!(
            resolver.resolve("monitoring.coreos.com", "ServiceMonitor"),
            Some(ResourceScope::Namespaced)
        );
        assert_eq!(
            resolver.resolve("cert-manager.io", "ClusterIssuer"),
            Some(ResourceScope::Cluster)
        );
        assert_eq!(
            resolver.resolve("traefik.io", "IngressRoute"),
            Some(ResourceScope::Namespaced)
        );
    }

    #[test]
    fn collects_crd_scopes_and_rejects_unknown_custom_kinds() {
        let mut resolver = ScopeResolver::new();
        resolver.insert_document(&crd("example.test", "Widget", "Cluster"));
        assert_eq!(
            resolver.resolve("example.test", "Widget"),
            Some(ResourceScope::Cluster)
        );
        assert_eq!(resolver.resolve("example.test", "UnknownWidget"), None);
    }

    #[test]
    fn rendered_crds_override_fallback_scopes() {
        let mut resolver = ScopeResolver::new();
        resolver.insert_document(&crd("cert-manager.io", "Certificate", "Cluster"));
        assert_eq!(
            resolver.resolve("cert-manager.io", "Certificate"),
            Some(ResourceScope::Cluster)
        );
    }
}
