//! Installing Argo CD into a test cluster.
//!
//! The repository keeps a headless Argo CD overlay in `e2e/argocd`: the
//! application controller, repo server and `ApplicationSet` controller are
//! enabled (the latter expands `ApplicationSet` apps for validation), while the
//! API server, DEX and notifications controllers are scaled to zero. Astrarium
//! renders that overlay with `kustomize`, applies CRDs first, waits for them to
//! become established, then applies the remaining objects with server-side
//! apply.
//!
//! Installation orchestration lives in `argo_cd`; readiness waits live in
//! `wait`.

mod argo_cd;
mod wait;

pub use argo_cd::{InstallError, install_argo_cd};
