//! Kubernetes diagnostics collection.
//!
//! [`DiagnosticsCollector`] gathers best-effort failure diagnostics through the
//! `KubeApi` trait: Argo CD Application status, pods, container logs and
//! events. The collector and its inherent implementation live in `app`, Argo
//! CD control-plane log collection in `argocd`, and the dynamic-object parsers
//! in `parse`.

mod app;
mod argocd;
mod parse;

#[cfg(test)]
mod tests;

pub use app::DiagnosticsCollector;
