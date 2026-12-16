//! Local file verification against locked invariants.

use thiserror::Error;

use super::{DigestKind, Lock};
use crate::digest::{git_blob_sha1, sha256_hex};

/// A local vendored file that does not match the invariants recorded in a lock.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LockFileIssue {
    /// The file's SHA-256 digest differs from the locked digest.
    #[error("{file} hashes to {actual}, lock records {expected}")]
    Digest {
        /// Repository-relative path of the vendored file.
        file: String,
        /// Digest computed from the local bytes, `sha256:<hex>`.
        actual: String,
        /// Digest recorded in the lock.
        expected: String,
    },
    /// The file's byte size differs from the locked size.
    #[error("{file} is {actual} bytes, lock records {expected}")]
    Size {
        /// Repository-relative path of the vendored file.
        file: String,
        /// Size of the local file in bytes.
        actual: u64,
        /// Size recorded in the lock.
        expected: u64,
    },
    /// The file's git blob SHA-1 differs from the locked source reference.
    #[error("{file} has git blob {actual}, lock records {expected}")]
    GitBlob {
        /// Repository-relative path of the vendored file.
        file: String,
        /// Git blob SHA-1 computed from the local bytes.
        actual: String,
        /// Source reference recorded in the lock, `git-blob:<sha>`.
        expected: String,
    },
}

impl Lock {
    /// Compares local file bytes against the digest, size, and, for git blob
    /// locks, blob id recorded in the lock.
    ///
    /// Returns one issue per invariant that does not hold; an empty vector
    /// means every recorded invariant matches.
    #[must_use]
    pub fn file_issues(&self, bytes: &[u8]) -> Vec<LockFileIssue> {
        let mut issues = Vec::new();
        let digest = format!("sha256:{}", sha256_hex(bytes));
        if digest != self.digest {
            issues.push(LockFileIssue::Digest {
                file: self.file.clone(),
                actual: digest,
                expected: self.digest.clone(),
            });
        }
        let size = bytes.len() as u64;
        if size != self.size {
            issues.push(LockFileIssue::Size {
                file: self.file.clone(),
                actual: size,
                expected: self.size,
            });
        }
        if self.digest_kind == DigestKind::GitBlob {
            let actual = git_blob_sha1(bytes);
            if self.source_ref.strip_prefix("git-blob:") != Some(actual.as_str()) {
                issues.push(LockFileIssue::GitBlob {
                    file: self.file.clone(),
                    actual,
                    expected: self.source_ref.clone(),
                });
            }
        }
        issues
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest::sha256_hex;
    use crate::lock::LOCK_FORMAT;

    fn lock() -> Lock {
        Lock {
            format: LOCK_FORMAT,
            tool_version: "0.1.0".to_owned(),
            name: "demo".to_owned(),
            version: "1.2.3".to_owned(),
            tag: "v1.2.3".to_owned(),
            commit: "a".repeat(40),
            verified: true,
            digest: format!("sha256:{}", "b".repeat(64)),
            digest_kind: DigestKind::Asset,
            source_ref: "release-asset:1".to_owned(),
            file: "demo/manifests/demo-v1.2.3.yaml".to_owned(),
            size: 42,
            hold: false,
        }
    }

    fn lock_for(bytes: &[u8]) -> Lock {
        let mut lock = lock();
        lock.digest = format!("sha256:{}", sha256_hex(bytes));
        lock.size = bytes.len() as u64;
        lock
    }

    #[test]
    fn reports_no_file_issues_for_matching_bytes() {
        let bytes = b"kind: Service\n";
        let lock = lock_for(bytes);
        assert!(
            lock.file_issues(bytes).is_empty(),
            "{:?}",
            lock.file_issues(bytes)
        );

        let mut git_blob_lock = lock_for(bytes);
        git_blob_lock.digest_kind = DigestKind::GitBlob;
        git_blob_lock.source_ref = format!("git-blob:{}", git_blob_sha1(bytes));
        assert!(
            git_blob_lock.file_issues(bytes).is_empty(),
            "{:?}",
            git_blob_lock.file_issues(bytes)
        );
    }

    #[test]
    fn reports_a_digest_mismatch() {
        let lock = lock_for(b"hello");
        let actual = b"world";
        let expected = LockFileIssue::Digest {
            file: lock.file.clone(),
            actual: format!("sha256:{}", sha256_hex(actual)),
            expected: lock.digest.clone(),
        };
        assert_eq!(lock.file_issues(actual), vec![expected]);
    }

    #[test]
    fn reports_a_size_mismatch() {
        let bytes = b"hello";
        let mut lock = lock_for(bytes);
        lock.size += 1;
        assert_eq!(
            lock.file_issues(bytes),
            vec![LockFileIssue::Size {
                file: lock.file.clone(),
                actual: bytes.len() as u64,
                expected: lock.size,
            }]
        );
    }

    #[test]
    fn reports_a_git_blob_mismatch() {
        let bytes = b"hello";
        let mut lock = lock_for(bytes);
        lock.digest_kind = DigestKind::GitBlob;
        lock.source_ref = format!("git-blob:{}", "0".repeat(40));
        let expected = LockFileIssue::GitBlob {
            file: lock.file.clone(),
            actual: git_blob_sha1(bytes),
            expected: lock.source_ref.clone(),
        };
        assert_eq!(lock.file_issues(bytes), vec![expected]);
    }
}
