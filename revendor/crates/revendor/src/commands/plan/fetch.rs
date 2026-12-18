//! Fetching the upstream artifact for one release.

use miette::Result;
use revendor_core::catalog::{Component, Source};
use revendor_core::changeset::Upstream;
use revendor_core::digest;
use revendor_core::lock::DigestKind;
use revendor_core::release::CommitInfo;
use revendor_core::template;
use revendor_fetch::SourceClient;
use semver::Version;

use super::notes::CollectedReleaseNotes;
use crate::context::Context;

/// Maximum number of bytes a release asset download may return.
const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;

/// The artifact fetched for one upstream release.
pub(in crate::commands) struct Fetched {
    /// Target semantic version.
    pub(in crate::commands) version: Version,
    /// Upstream tag.
    pub(in crate::commands) tag: String,
    /// Commit the tag resolved to.
    pub(in crate::commands) commit: CommitInfo,
    /// Downloaded bytes.
    pub(in crate::commands) bytes: Vec<u8>,
    /// Digest of the bytes.
    pub(in crate::commands) digest: String,
    /// Where the digest came from.
    pub(in crate::commands) digest_kind: DigestKind,
    /// Immutable upstream reference.
    pub(in crate::commands) source_ref: String,
    /// Release URL.
    pub(in crate::commands) release_url: Option<String>,
}

impl Fetched {
    /// Builds the core change-set input from this artifact and its release notes.
    #[must_use]
    pub(in crate::commands) fn upstream<'a>(
        &'a self,
        notes: &'a CollectedReleaseNotes,
    ) -> Upstream<'a> {
        Upstream {
            version: &self.version,
            tag: &self.tag,
            commit: &self.commit,
            digest: self.digest.clone(),
            digest_kind: self.digest_kind,
            source_ref: self.source_ref.clone(),
            bytes: &self.bytes,
            release_url: self.release_url.clone(),
            notes: &notes.notes,
            rendered_notes: &notes.rendered_notes,
        }
    }
}

/// Fetches an upstream release through the context's cached source client.
///
/// # Errors
///
/// Returns an error when the component's source client is unavailable or the
/// release cannot be fetched or verified.
pub(in crate::commands) async fn fetch_cached(
    context: &Context,
    component: &Component,
    version: &Version,
    tag: &str,
) -> Result<Fetched> {
    use miette::IntoDiagnostic as _;

    let source = context.source(component).into_diagnostic()?;
    fetch(source.as_ref(), component, version, tag).await
}

/// Fetches an upstream release through a source client.
///
/// # Errors
///
/// Returns an error when the release, its asset or file blob cannot be
/// resolved or downloaded, or when the downloaded bytes do not match their
/// digest.
pub(in crate::commands) async fn fetch(
    source: &dyn SourceClient,
    component: &Component,
    version: &Version,
    tag: &str,
) -> Result<Fetched> {
    use miette::IntoDiagnostic as _;

    let repository = Context::repository(component).into_diagnostic()?;
    let release_url = Some(format!(
        "https://github.com/{}/releases/tag/{tag}",
        component.repository
    ));
    match &component.source {
        Source::ReleaseAsset { asset } => {
            let release = source.release(&repository, tag).await.into_diagnostic()?;
            let rendered_version = version.to_string();
            let asset = template::render(asset, &rendered_version, &rendered_version);
            let Some(info) = release.assets.iter().find(|item| item.name == asset) else {
                return Err(miette::miette!(
                    "release {tag} of {} has no asset {asset}",
                    component.repository
                ));
            };
            let asset_id = info.id.to_string();
            let bytes = source
                .download_asset(&repository, &asset_id, MAX_ASSET_BYTES)
                .await
                .into_diagnostic()?;
            let (digest, digest_kind) = info.digest.as_ref().map_or_else(
                || {
                    (
                        format!("sha256:{}", digest::sha256_hex(&bytes)),
                        DigestKind::Computed,
                    )
                },
                |digest| (digest.clone(), DigestKind::Asset),
            );
            let commit = source
                .resolve_commit(&repository, tag)
                .await
                .into_diagnostic()?;
            Ok(Fetched {
                version: version.clone(),
                tag: tag.to_owned(),
                commit,
                bytes,
                digest,
                digest_kind,
                source_ref: format!("release-asset:{asset_id}"),
                release_url,
            })
        }
        Source::GitFile { path } => {
            let commit = source
                .resolve_commit(&repository, tag)
                .await
                .into_diagnostic()?;
            let blob_sha = source
                .file_blob_sha(&repository, path, &commit.sha)
                .await
                .into_diagnostic()?;
            let bytes = source
                .blob(&repository, &blob_sha)
                .await
                .into_diagnostic()?;
            let actual = digest::git_blob_sha1(&bytes);
            if actual != blob_sha {
                return Err(miette::miette!(
                    "{path} at {} hashes to git blob {actual}, expected {blob_sha}",
                    commit.sha
                ));
            }
            Ok(Fetched {
                version: version.clone(),
                tag: tag.to_owned(),
                commit,
                digest: format!("sha256:{}", digest::sha256_hex(&bytes)),
                digest_kind: DigestKind::GitBlob,
                source_ref: format!("git-blob:{blob_sha}"),
                bytes,
                release_url,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use revendor_core::lock::DigestKind;
    use revendor_core::release::{CommitInfo, ReleaseNote};
    use semver::Version;

    use super::Fetched;
    use crate::commands::plan::notes::CollectedReleaseNotes;

    fn fetched() -> Fetched {
        let version: Version = "1.2.3".parse().expect("version");
        Fetched {
            version,
            tag: "v1.2.3".to_owned(),
            commit: CommitInfo {
                sha: "a".repeat(40),
                verified: true,
                committed_at: Timestamp::now(),
            },
            bytes: b"manifest\n".to_vec(),
            digest: format!("sha256:{}", "b".repeat(64)),
            digest_kind: DigestKind::Asset,
            source_ref: "release-asset:42".to_owned(),
            release_url: Some("https://example.invalid/release".to_owned()),
        }
    }

    #[test]
    fn upstream_forwards_artifact_and_notes() {
        let fetched = fetched();
        let notes = CollectedReleaseNotes {
            notes: vec![ReleaseNote {
                version: "1.2.3".to_owned(),
                tag: "v1.2.3".to_owned(),
                url: "https://example.invalid/notes".to_owned(),
                body: Some("body".to_owned()),
            }],
            rendered_notes: vec![Some("rendered".to_owned())],
        };
        let upstream = fetched.upstream(&notes);
        assert_eq!(upstream.version, &fetched.version);
        assert_eq!(upstream.tag, fetched.tag);
        assert_eq!(upstream.commit.sha, fetched.commit.sha);
        assert_eq!(upstream.commit.verified, fetched.commit.verified);
        assert_eq!(upstream.digest, fetched.digest);
        assert_eq!(upstream.digest_kind, fetched.digest_kind);
        assert_eq!(upstream.source_ref, fetched.source_ref);
        assert_eq!(upstream.bytes, fetched.bytes.as_slice());
        assert_eq!(upstream.release_url, fetched.release_url);
        assert_eq!(upstream.notes.len(), 1);
        assert_eq!(upstream.notes[0].version, "1.2.3");
        assert_eq!(upstream.rendered_notes, notes.rendered_notes);
    }
}
