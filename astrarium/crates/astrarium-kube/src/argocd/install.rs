//! Installing Argo CD into a test cluster.
//!
//! The repository keeps a headless Argo CD overlay in `e2e/argocd`: the
//! application controller and repo server are enabled, while the API server,
//! DEX, notifications and `ApplicationSet` controllers are scaled to zero
//! (`ApplicationSet` stays disabled until an ApplicationSet-based app/test
//! joins e2e). Astrarium renders that overlay with `kustomize`, applies CRDs
//! first, waits for them to become established, then applies the remaining
//! objects with server-side apply.
//!
//! Installation orchestration lives in `argo_cd`; readiness waits live in
//! `wait`.

mod argo_cd;
mod wait;

pub use argo_cd::{InstallError, install_argo_cd};
