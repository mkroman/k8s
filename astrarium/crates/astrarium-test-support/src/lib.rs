//! Reusable test fakes for Astrarium.
//!
//! The crate owns every in-memory double that the workspace test suites share,
//! so a fake lives next to the trait it implements instead of being copied into
//! each test crate. Every fake implements a production trait, which lets a test
//! pass it to the real orchestrator without an adapter:
//!
//! - [`FakeClock`] implements [`astrarium_suite::clock::Clock`] and advances
//!   its own time on every sleep;
//! - [`FakeCommandRunner`] implements
//!   [`astrarium_toolchain::command::CommandRunner`] with queued responses and
//!   recorded invocations, and [`transient_error`] builds a retryable
//!   [`astrarium_toolchain::command::CommandError`];
//! - [`FakeKubeApi`] implements [`astrarium_kube::kube::KubeApi`], records every
//!   write and answers the reads that orchestration polls.
//!
//! ```
//! use astrarium_test_support::{FakeClock, FakeCommandRunner, FakeKubeApi};
//!
//! let runner = FakeCommandRunner::new();
//! runner.push_output_for("template", "apiVersion: v1\nkind: ConfigMap\n");
//! let clock = FakeClock::default();
//! let kube = FakeKubeApi::new();
//! assert!(clock.sleeps().is_empty());
//! assert!(kube.applied().is_empty());
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod fake_clock;
mod fake_command;
mod fake_kube;

pub use fake_clock::FakeClock;
pub use fake_command::{FakeCommandRunner, transient_error};
pub use fake_kube::{ApplyCall, DeleteCall, DynamicApplyCall, FakeKubeApi};
