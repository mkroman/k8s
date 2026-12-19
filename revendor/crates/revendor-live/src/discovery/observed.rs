//! Observed values inferred from literal versions and OCI references.

use revendor_core::{OccurrenceValue, PinPolicy};
use semver::Version;

use crate::oci::OciReference;

/// Infers a strict `SemVer` version from a literal value, optionally prefixed
/// with a lowercase `v`.
pub(super) fn infer_version(value: &str) -> Option<String> {
    let candidate = value.strip_prefix('v').unwrap_or(value);
    if candidate.is_empty() {
        return None;
    }
    Version::parse(candidate).ok()?;
    Some(candidate.to_owned())
}

/// Returns the pin policy implied by a reference's tag and digest.
pub(super) const fn pin_policy(reference: &OciReference) -> Option<PinPolicy> {
    match (reference.tag().is_some(), reference.digest().is_some()) {
        (true, true) => Some(PinPolicy::TagAndDigest),
        (true, false) => Some(PinPolicy::Tag),
        (false, true) => Some(PinPolicy::Digest),
        (false, false) => None,
    }
}

/// Builds observed fields for an OCI reference observed as `raw`.
pub(super) fn observed_image(reference: &OciReference, raw: String) -> OccurrenceValue {
    let tag = reference.tag().map(|tag| tag.as_str().to_owned());
    let digest = reference.digest().map(|digest| digest.as_str().to_owned());
    OccurrenceValue {
        raw,
        version: tag.as_deref().and_then(infer_version),
        tag,
        digest,
    }
}

/// Builds observed fields for a reference assembled from separate values.
pub(super) fn observed_parts(
    raw: String,
    tag: Option<&str>,
    digest: Option<&str>,
) -> OccurrenceValue {
    OccurrenceValue {
        raw,
        version: tag.and_then(infer_version),
        tag: tag.map(str::to_owned),
        digest: digest.map(str::to_owned),
    }
}
