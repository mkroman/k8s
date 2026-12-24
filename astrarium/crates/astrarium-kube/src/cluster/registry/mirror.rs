//! Generated containerd mirror configuration.
//!
//! Every registry mirror becomes a `hosts.toml` file under the run's working
//! directory and is bind-mounted into each node. Docker Hub additionally gets
//! a `registry-1.docker.io` alias directory. Endpoint validation and rendering
//! of the per-mirror directories and `hosts.toml` contents live in `hosts`.
//! Mount preparation lives in `prepare`, and node authentication lives in
//! `auth`.

mod hosts;
mod prepare;

pub(super) use hosts::{endpoint_host, normalize_upstream, resolve_endpoint, validate_upstream};
pub(crate) use prepare::{MirrorMount, prepare};
