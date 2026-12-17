//! The local Helm chart repository served to Argo CD.
//!
//! A chart repository is a directory of `.tgz` files plus a generated
//! `index.yaml`. Astrarium binds an ephemeral TCP port, writes the index with
//! the reachable host address, and serves exactly that directory read-only.
//!
//! The server lifecycle and configuration live in `server`. HTTP request
//! handling and path security live in `handler`; host resolution and URL
//! formatting live in `host`.

mod handler;
mod host;
mod server;

pub use host::resolve_host;
pub use server::{HttpChartRepository, ServedChartRepository};
