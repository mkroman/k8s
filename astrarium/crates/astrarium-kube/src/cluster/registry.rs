//! Registry mirror configuration for kind nodes.
//!
//! Docker Hub is special: containerd resolves `docker.io` images through
//! `registry-1.docker.io`, so both host directories must exist. Every mirror
//! gets a `hosts.toml` file that is bind-mounted into each node from the run's
//! working directory.
//!
//! The root re-exports [`MirrorMount`] and [`prepare`]. Host resolution lives
//! in `host`, node authentication in `auth`, registry credentials for
//! preflight/API pulls in `credentials` and the generated mirror layout in
//! `mirror`.

mod auth;
mod authority;
mod credentials;
mod host;
mod mirror;
mod validate;

pub use authority::validate_registry_authority;
pub use credentials::{RegistryAuth, RegistryCredentials};
pub use host::resolve_registry_host;
pub(super) use mirror::{MirrorMount, prepare};
pub use validate::{ValidatedRegistryMirror, validate_registry_mirrors};
