//! Cluster lifecycle.
//!
//! Astrarium runs every test suite in a disposable [kind](https://kind.sigs.k8s.io/)
//! cluster. This module owns creation, reuse, kubeconfig handling and deletion.
//! It deliberately never shells out to `docker`: the generated kind
//! configuration and containerd `hosts.toml` files are the only integration
//! points with the container runtime.

mod containerd;
mod docker;
mod error;
mod kind;
mod kind_config;
mod options;
mod registry;

pub use docker::{remove_image_from_nodes, verify_containerd_config};
pub use error::ClusterError;
pub use kind::{ClusterHandle, KindCluster, is_owned_cluster_name};
pub use options::{ClusterOptions, ClusterOverrides};
pub use registry::resolve_registry_host;
