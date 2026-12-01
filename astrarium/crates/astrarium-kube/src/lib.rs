//! Kubernetes API client, probes, Argo CD resources and kind clusters for
//! Astrarium.
//!
//! This crate owns everything that talks to a cluster: the [`kube`] boundary
//! over the Kubernetes API, the generic [`probe`] checks, the typed Argo CD
//! [`argocd`] resources and installation, and the [`cluster`] lifecycle for
//! disposable kind clusters. The suite model lives in `astrarium-suite` and the
//! external toolchain in `astrarium-toolchain`; `astrarium-core` re-exports
//! these modules and keeps the run, upgrade, diagnostics and telemetry
//! orchestration.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod argocd;
pub mod cluster;
pub mod kube;
pub mod probe;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use argocd::{AppProject, AppProjectSpec, Application, ApplicationSpec};
pub use cluster::{ClusterError, ClusterHandle, ClusterOptions, ClusterProvider};
pub use kube::{KubeApi, KubeClient, KubeError};
