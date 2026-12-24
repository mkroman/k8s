//! Cluster lifecycle.
//!
//! Astrarium runs every test suite in a disposable [kind](https://kind.sigs.k8s.io/)
//! cluster. This module owns creation, reuse, kubeconfig handling, deletion
//! and Docker API image operations. It deliberately never shells out to
//! `docker`: the generated kind configuration, containerd `hosts.toml` files
//! and the Docker API are the only integration points with the container
//! runtime.

mod containerd;
mod docker;
mod error;
mod kind;
mod kind_config;
mod options;
mod registry;

pub use docker::{
    DockerHostImageBackend, HostImageBackend, HostImagePullOptions, prepull_host_image,
    remove_image_from_nodes, verify_containerd_config,
};
pub use error::ClusterError;
pub use kind::{ClusterHandle, KindCluster, is_owned_cluster_name};
pub use options::{ClusterOptions, ClusterOverrides};
pub use registry::{
    RegistryAuth, RegistryCredentials, ValidatedRegistryMirror, resolve_registry_host,
    validate_registry_authority, validate_registry_mirrors,
};
