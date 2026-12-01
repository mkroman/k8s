//! Reusable test fakes for the Kubernetes and Argo CD layer.
//!
//! The module is compiled for this crate's unit tests and when the `testing`
//! feature is enabled. `astrarium-core` re-exports [`FakeKubeApi`] from its own
//! `testing` module, and `astrarium-test-support` exposes the fakes as the
//! dependency-light entry point for external test crates.
//!
//! [`FakeKubeApi`] implements the production [`crate::kube::KubeApi`] trait, so
//! a test can pass it to the real orchestrator code without a live cluster.

mod fake_kube;

#[cfg(test)]
mod support;

pub use fake_kube::{ApplyCall, DeleteCall, DynamicApplyCall, FakeKubeApi};

#[cfg(test)]
pub(crate) use support::{FakeClock, FakeCommandRunner};
