//! Core runtime library for Astrarium, a test orchestrator for Kubernetes
//! GitOps.
//!
//! The workspace separates the pure suite model, the external toolchain, chart
//! rendering, the cluster layer, observability and runtime orchestration. The
//! `astrarium-suite` crate owns the native suite manifest, the semantic value
//! types, the plan model, the shared time primitives and Kubernetes document
//! splitting, so it can be tested and versioned without the Kubernetes, Docker
//! and telemetry stacks. The `astrarium-selection` crate owns Git-backed change
//! selection. The `astrarium-toolchain` crate owns external command
//! execution, credential redaction and host discovery. The `astrarium-render`
//! crate owns Helm and Kustomize rendering and the local chart repository. The
//! `astrarium-kube` crate owns the Kubernetes API boundary, probes, Argo CD
//! resources and installation, and the kind cluster lifecycle. The
//! `astrarium-observability` crate owns diagnostics and telemetry. This crate
//! owns the run and upgrade orchestration.
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod run;
pub mod upgrade;
