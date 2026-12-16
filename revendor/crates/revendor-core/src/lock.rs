//! The per-component lock file.

use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::digest::{git_blob_sha1, sha256_hex};
use crate::error::{CoreError, Result};

/// Schema version of the lock format written by this tool.
pub const LOCK_FORMAT: u32 = 1;

/// Where the recorded digest came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DigestKind {
    /// The digest GitHub reports for a release asset.
    Asset,
    /// The git blob SHA-1 reported by the contents API.
    GitBlob,
    /// A digest computed from the downloaded bytes when GitHub reports none.
    Computed,
}

impl DigestKind {
    /// Human-readable label used in reports.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Asset => "asset digest",
            Self::GitBlob => "git blob",
            Self::Computed => "computed",
        }
    }
}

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

/// Verified state for one component.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    /// Lock schema version.
    pub format: u32,
    /// Version of `revendor` that wrote the lock.
    pub tool_version: String,
    /// Component name.
    pub name: String,
    /// Semantic version without the tag prefix.
    pub version: String,
    /// Upstream tag.
    pub tag: String,
    /// Full commit SHA the tag resolved to.
    pub commit: String,
    /// Whether GitHub reports the commit signature as verified.
    pub verified: bool,
    /// Digest of the vendored file, `sha256:<hex>`.
    pub digest: String,
    /// Where the digest came from.
    pub digest_kind: DigestKind,
    /// Immutable upstream reference: `release-asset:<id>` or `git-blob:<sha>`.
    pub source_ref: String,
    /// Repository-relative path of the vendored file.
    pub file: String,
    /// Size of the vendored file in bytes.
    pub size: u64,
    /// Human-owned suppression flag; preserved verbatim by the updater.
    #[serde(default)]
    pub hold: bool,
}

impl Lock {
    /// Returns the repository-relative lock path for a component.
    #[must_use]
    pub fn path_for(lock_dir: &str, component: &str) -> String {
        format!("{lock_dir}/{component}.toml")
    }

    /// Loads and validates a lock file.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError`] when the file cannot be read or parsed, or when
    /// the lock does not describe `component`.
    pub fn load(path: &Path, component: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|source| CoreError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let lock: Self = toml::from_str(&text).map_err(|source| CoreError::TomlRead {
            path: path.to_path_buf(),
            source,
        })?;
        lock.validate(component)?;
        Ok(lock)
    }

    /// Serialises the lock in canonical TOML.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError`] when the lock cannot be serialised to TOML.
    pub fn to_toml(&self) -> Result<String> {
        let mut text = toml::to_string_pretty(self)?;
        if !text.ends_with('\n') {
            text.push('\n');
        }
        Ok(text)
    }

    fn validate(&self, component: &str) -> std::result::Result<(), LockError> {
        if self.format != LOCK_FORMAT {
            return Err(LockError::Format {
                component: component.to_owned(),
                format: self.format,
                expected: LOCK_FORMAT,
            });
        }
        if self.name != component {
            return Err(LockError::WrongComponent {
                component: component.to_owned(),
                name: self.name.clone(),
            });
        }
        if self.version.parse::<semver::Version>().is_err() {
            return Err(LockError::InvalidVersion {
                component: component.to_owned(),
                version: self.version.clone(),
            });
        }
        if !self.digest.starts_with("sha256:") || self.digest.len() != 71 {
            return Err(LockError::InvalidDigest {
                component: component.to_owned(),
                digest: self.digest.clone(),
            });
        }
        if self.commit.len() != 40 || !self.commit.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(LockError::InvalidCommit {
                component: component.to_owned(),
                commit: self.commit.clone(),
            });
        }
        if !(self.source_ref.starts_with("release-asset:")
            || self.source_ref.starts_with("git-blob:"))
        {
            return Err(LockError::InvalidSourceRef {
                component: component.to_owned(),
                source_ref: self.source_ref.clone(),
            });
        }
        Ok(())
    }

    /// Returns the hex digest without the `sha256:` prefix.
    #[must_use]
    pub fn digest_hex(&self) -> &str {
        self.digest.strip_prefix("sha256:").unwrap_or(&self.digest)
    }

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

/// Errors raised while validating a lock file.
#[derive(Debug, Error)]
pub enum LockError {
    /// The lock uses an unsupported schema version.
    #[error("invalid lock for {component}: unsupported format {format}, expected {expected}")]
    Format {
        /// The component the lock belongs to.
        component: String,
        /// Format found in the lock.
        format: u32,
        /// Format this tool writes.
        expected: u32,
    },
    /// The lock belongs to a different component.
    #[error("invalid lock for {component}: lock names component {name:?}")]
    WrongComponent {
        /// The component the lock was loaded for.
        component: String,
        /// The component named inside the lock.
        name: String,
    },
    /// The recorded version is not valid semver.
    #[error("invalid lock for {component}: version {version:?} is not semver")]
    InvalidVersion {
        /// The component the lock belongs to.
        component: String,
        /// The offending version.
        version: String,
    },
    /// The recorded digest is not `sha256:<hex>`.
    #[error("invalid lock for {component}: digest {digest:?} is not sha256:<hex>")]
    InvalidDigest {
        /// The component the lock belongs to.
        component: String,
        /// The offending digest.
        digest: String,
    },
    /// The recorded commit is not a full SHA.
    #[error("invalid lock for {component}: commit {commit:?} is not a full SHA")]
    InvalidCommit {
        /// The component the lock belongs to.
        component: String,
        /// The offending commit.
        commit: String,
    },
    /// The immutable source reference is not recognised.
    #[error("invalid lock for {component}: source_ref {source_ref:?} is not recognised")]
    InvalidSourceRef {
        /// The component the lock belongs to.
        component: String,
        /// The offending source reference.
        source_ref: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn round_trips_canonically() {
        let lock = lock();
        let text = lock.to_toml().expect("serialises");
        let parsed: Lock = toml::from_str(&text).expect("parses");
        assert_eq!(parsed.version, lock.version);
        assert_eq!(parsed.to_toml().expect("serialises"), text);
    }

    #[test]
    fn rejects_wrong_component() {
        let lock = lock();
        assert!(lock.validate("other").is_err());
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
