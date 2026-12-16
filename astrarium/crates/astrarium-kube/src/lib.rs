//! Kubernetes API client, probes, Argo CD resources and kind clusters for
//! Astrarium.
//!
//! This crate owns everything that talks to a cluster: the [`kube`] boundary
//! over the Kubernetes API, the generic [`probe`] checks, the typed Argo CD
//! [`argocd`] resources and installation, and the [`cluster`] lifecycle for
//! disposable kind clusters. The suite model lives in `astrarium-suite` and the
//! external toolchain in `astrarium-toolchain`; run, upgrade, diagnostics and
//! telemetry orchestration live in `astrarium-runtime`, and chart rendering lives
//! in `astrarium-render`.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

pub mod argocd;
pub mod cluster;
pub mod kube;
pub mod probe;

pub use argocd::{AppProject, AppProjectSpec, Application, ApplicationSpec};
pub use cluster::{ClusterError, ClusterHandle, ClusterOptions, ClusterOverrides};
pub use kube::{KubeApi, KubeClient, KubeError};
