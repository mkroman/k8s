//! Change planning, application, and the generated pull request body.

use thiserror::Error;

mod apply;
mod build;
mod model;
mod pr;
mod release_notes;

pub use apply::apply;
pub use build::{BuildOptions, Upstream, build};
pub use model::{CHANGESET_FORMAT, ChangeSet, FileChange};
pub use pr::PR_BODY_LIMIT;
pub use release_notes::{PreparedReleaseNote, prepare_release_note_body};

/// Errors raised while building, decoding, or applying a change set.
#[derive(Debug, Error)]
pub enum ChangeSetError {
    /// The update would remove CRDs without an explicit override.
    #[error(
        "refused {component}: the new release removes CRDs ({}); pass --allow-crd-removal if the stored resources are safe to lose",
        crds.join(", ")
    )]
    CrdsRemoved {
        /// The component being updated.
        component: String,
        /// Names of the CRDs the new release drops.
        crds: Vec<String>,
    },
    /// The downloaded bytes do not match the digest the plan recorded.
    #[error(
        "assertion failed for {component}: downloaded bytes hash to {actual}, expected {expected}"
    )]
    DigestMismatch {
        /// The component being updated.
        component: String,
        /// Digest computed from the downloaded bytes.
        actual: String,
        /// Digest the plan recorded.
        expected: String,
    },
    /// A configured assertion matched a different number of times than
    /// expected.
    #[error(
        "assertion failed for {component}: {text:?} occurs {found} times in the downloaded file, expected {expected}"
    )]
    AssertionCount {
        /// The component being updated.
        component: String,
        /// The rendered assertion text.
        text: String,
        /// Number of occurrences found.
        found: usize,
        /// Number of occurrences expected.
        expected: usize,
    },
    /// A change set payload does not match the digest recorded with it.
    #[error("assertion failed for {component}: change set payload for {path} hashes to {actual}")]
    PayloadDigest {
        /// The component being applied.
        component: String,
        /// The path whose payload was decoded.
        path: String,
        /// Digest computed from the decoded payload.
        actual: String,
    },
    /// A change set payload's decoded length does not match the recorded size.
    #[error(
        "assertion failed for {component}: change set payload for {path} is {actual} bytes, expected {expected}"
    )]
    PayloadSize {
        /// The component being applied.
        component: String,
        /// The path whose payload was decoded.
        path: String,
        /// Length of the decoded payload in bytes.
        actual: u64,
        /// Size recorded in the change set.
        expected: u64,
    },
    /// A written file did not retain the contents that were written.
    #[error("assertion failed for {component}: {path} did not retain its contents after writing")]
    WriteVerification {
        /// The component being applied.
        component: String,
        /// The path that was written.
        path: String,
    },
    /// A file payload is not valid base64.
    #[error("invalid base64 in {context}: {error}")]
    Base64 {
        /// The path whose payload could not be decoded.
        context: String,
        /// The decoder error.
        error: base64::DecodeError,
    },
    /// A delete operation has no contents to decode.
    #[error("invalid base64 in {context}: delete operation has no contents")]
    NoContents {
        /// The path of the delete operation.
        context: String,
    },
}
