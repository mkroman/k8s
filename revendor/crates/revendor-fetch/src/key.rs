//! Platform-qualified cache keys and content digests.

use std::fmt::{Display, Formatter, Result as FmtResult};

use revendor_core::RepositoryId;
use revendor_core::digest;
use serde::{Deserialize, Serialize};

/// Schema version of [`CacheKey`].
///
/// Bump this when the meaning or serialized form of a key changes, so on-disk
/// entries from an older key layout are not reused.
pub const CACHE_KEY_VERSION: u16 = 1;

/// A cache key for one immutable object or one per-run snapshot.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheKey {
    version: u16,
    source: RepositoryId,
    object: ObjectId,
}

impl CacheKey {
    /// Builds a key for the current cache-key version.
    #[must_use]
    pub const fn new(source: RepositoryId, object: ObjectId) -> Self {
        Self {
            version: CACHE_KEY_VERSION,
            source,
            object,
        }
    }

    /// Returns the key schema version.
    #[must_use]
    pub const fn version(&self) -> u16 {
        self.version
    }

    /// Returns the upstream repository identity.
    #[must_use]
    pub const fn source(&self) -> &RepositoryId {
        &self.source
    }

    /// Returns the object identity within the repository.
    #[must_use]
    pub const fn object(&self) -> &ObjectId {
        &self.object
    }

    /// Returns a stable fingerprint suitable for diagnostics.
    ///
    /// The fingerprint hashes the canonical key, so a warning can identify a
    /// cache entry without logging a locator that may contain credentials.
    #[must_use]
    pub fn fingerprint(&self) -> ContentDigest {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        ContentDigest::sha256(&bytes)
    }
}

/// The upstream object a cache entry describes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ObjectId {
    /// One page of a release listing.
    ReleasePage {
        /// One-based page number.
        page: u32,
        /// Requested page size.
        per_page: u32,
    },
    /// A release or release-like object addressed by tag.
    Release {
        /// Upstream tag.
        tag: String,
    },
    /// A batch of issue or pull request numbers looked up for details.
    IssueNumbers {
        /// Sorted, unique issue numbers.
        numbers: Vec<u64>,
    },
    /// A revision (tag, branch or commit) resolved to a commit.
    Revision {
        /// The revision that was resolved.
        rev: String,
    },
    /// A commit addressed by its immutable id.
    Commit {
        /// The full commit id.
        commit: String,
    },
    /// A repository file addressed by commit and path.
    FileAtRevision {
        /// The full commit id.
        commit: String,
        /// Repository-relative file path.
        path: String,
    },
    /// A content-addressed blob.
    Blob {
        /// The upstream blob id or digest.
        digest: String,
    },
    /// A release asset addressed by its platform-specific id.
    ReleaseAsset {
        /// The platform-specific asset id.
        id: String,
    },
    /// An OCI manifest addressed by digest.
    RegistryManifest {
        /// The manifest digest.
        digest: String,
    },
    /// An OCI blob addressed by digest.
    RegistryBlob {
        /// The blob digest.
        digest: String,
    },
    /// A generic HTTP resource addressed by URL.
    ///
    /// The caller must pass a sanitized URL; the cache stores and displays the
    /// string as-is and does not strip userinfo or query strings.
    HttpResource {
        /// The sanitized resource URL.
        url: String,
    },
}

/// A content digest recorded by the cache.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContentDigest(String);

impl ContentDigest {
    /// Computes the SHA-256 digest of `bytes`.
    #[must_use]
    pub fn sha256(bytes: &[u8]) -> Self {
        Self(format!("sha256:{}", digest::sha256_hex(bytes)))
    }

    /// Returns the digest as `algorithm:hex`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for ContentDigest {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        formatter.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use revendor_core::{RepositoryId, SourcePlatform};
    use serde_json::Error as JsonError;

    use super::{CacheKey, ContentDigest, ObjectId};

    fn repository(platform: SourcePlatform, locator: &str) -> RepositoryId {
        RepositoryId::try_new(platform, locator).expect("repository")
    }

    #[test]
    fn keys_keep_platforms_apart() {
        let github = CacheKey::new(
            repository(SourcePlatform::GitHub, "owner/name"),
            ObjectId::ReleasePage {
                page: 1,
                per_page: 100,
            },
        );
        let gitlab = CacheKey::new(
            repository(SourcePlatform::GitLab, "owner/name"),
            ObjectId::ReleasePage {
                page: 1,
                per_page: 100,
            },
        );
        assert_ne!(
            github, gitlab,
            "the same object on different platforms must have distinct cache keys"
        );
    }

    #[test]
    fn serializes_the_explicit_platform_name() -> Result<(), JsonError> {
        let key = CacheKey::new(
            repository(SourcePlatform::GitHub, "argoproj/argo-cd"),
            ObjectId::Commit {
                commit: "3d73af90".to_owned(),
            },
        );
        let json = serde_json::to_string(&key)?;
        assert!(
            json.contains("\"platform\":\"github\""),
            "expected the explicit platform name in {json}"
        );
        assert!(
            !json.contains("git-hub"),
            "kebab-case platform names must not appear in {json}"
        );
        Ok(())
    }

    #[test]
    fn content_digest_is_content_addressed() {
        let digest = ContentDigest::sha256(b"hello");
        assert_eq!(
            digest.as_str(),
            "sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }
}
