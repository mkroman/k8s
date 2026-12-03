//! Kubernetes API access through `kube`.
//!
//! [`KubeApi`] is a small object-safe boundary around the parts of the
//! Kubernetes API Astrarium needs. The production implementation is
//! [`KubeClient`]; tests use the in-memory `FakeKubeApi` from
//! `astrarium-test-support`. Objects cross the boundary as
//! [`kube::core::DynamicObject`]s so a fake does not need to model every
//! Kubernetes type.

mod api;
mod client;
mod error;
mod objects;
mod resources;
mod spec;

pub use api::KubeApi;
pub use client::KubeClient;
pub use error::KubeError;
pub use objects::{condition_is_true, crd_established, object};
pub use resources::{
    APP_PROJECT, APPLICATION, CLUSTER_ROLE, CLUSTER_ROLE_BINDING, CONFIG_MAP, CRON_JOB,
    CUSTOM_RESOURCE_DEFINITION, DAEMON_SET, DEPLOYMENT, EVENT, INGRESS, JOB, NAMESPACE,
    NETWORK_POLICY, PERSISTENT_VOLUME_CLAIM, POD, SECRET, SERVICE, SERVICE_ACCOUNT, STATEFUL_SET,
};
pub use spec::{
    ApplyOptions, DEFAULT_EXEC_TIMEOUT, DeleteOptions, ExecOutput, ExecRequest, LogRequest,
    ObjectReference, ProxyRequest, ResourceKey, ResourceType,
};
