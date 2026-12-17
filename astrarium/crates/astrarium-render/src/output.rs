//! Rendered manifest counting and content hashing.

use astrarium_suite::ContentHash;
use astrarium_suite::documents;

use crate::error::RenderError;

/// Counts Kubernetes objects in rendered YAML.
///
/// # Errors
///
/// Returns [`RenderError::Document`] when the YAML is invalid or a document is
/// not a Kubernetes object.
pub fn manifest_count(source: &str) -> Result<usize, RenderError> {
    Ok(documents::manifest_count(source)?)
}

/// Computes a stable SHA-256 content hash from labelled byte chunks.
pub(crate) fn content_hash<'a>(
    parts: impl IntoIterator<Item = (&'a str, &'a [u8])>,
) -> Result<ContentHash, RenderError> {
    use std::fmt::Write as _;

    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    for (label, bytes) in parts {
        hasher.update(label.as_bytes());
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
    }
    let hash = hasher.finalize();
    let mut encoded = String::with_capacity(hash.len() * 2);
    for byte in hash {
        let _ = write!(encoded, "{byte:02x}");
    }
    Ok(ContentHash::new(encoded)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_hash_is_stable_and_changes_with_input() {
        let first = content_hash([("values", b"{}".as_slice())]).expect("hash content");
        let second = content_hash([("values", b"{}".as_slice())]).expect("hash content");
        let third = content_hash([("values", b"{\"a\":1}".as_slice())]).expect("hash content");
        assert_eq!(first, second);
        assert_ne!(first, third);
        assert_eq!(first.as_str().len(), 64);
    }
}
