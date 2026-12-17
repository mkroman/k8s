//! Helpers shared by the render unit tests.
//!
//! The scripted command runner and the retryable error double live in
//! `astrarium-test-support`. Tests that build a full [`RenderRequest`] use the
//! request helper in their own test module, because the request type is only
//! reachable from the public API there.
//!
//! [`RenderRequest`]: crate::RenderRequest

use astrarium_suite::ChartVersion;

/// Parses a chart version in tests without repeating the error handling.
#[must_use]
pub(crate) fn version(value: &str) -> ChartVersion {
    value.parse::<ChartVersion>().expect("chart version")
}
