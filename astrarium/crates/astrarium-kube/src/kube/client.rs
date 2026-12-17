//! The production Kubernetes API client.
//!
//! Construction and the [`KubeApi`] implementation live in `kube_client`.
//! Dynamic API discovery and object identity live in `dynamic`, and pod exec
//! stream handling lives in `exec`.

mod dynamic;
mod exec;
mod kube_client;

pub use kube_client::KubeClient;
