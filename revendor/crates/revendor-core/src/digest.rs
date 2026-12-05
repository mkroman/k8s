//! Content digests and git object ids.

use sha1::Sha1;
use sha2::Sha256;

/// Returns the lowercase hex encoding of a byte slice.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Returns the SHA-256 digest of `bytes` as lowercase hex.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

/// Returns the git blob SHA-1 of `bytes` as lowercase hex.
///
/// This is the same object id the GitHub contents and blobs APIs report.
#[must_use]
pub fn git_blob_sha1(bytes: &[u8]) -> String {
    use sha1::Digest as _;
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", bytes.len()).as_bytes());
    hasher.update(bytes);
    hex(&hasher.finalize())
}
