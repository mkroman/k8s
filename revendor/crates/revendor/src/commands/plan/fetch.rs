//! Fetching the upstream artifact for one release.

use miette::IntoDiagnostic as _;
use revendor_core::catalog::{Component, Source};
use revendor_core::digest::{git_blob_sha1, sha256_hex};
use revendor_core::lock::DigestKind;
use revendor_core::release::CommitInfo;
use revendor_core::template::render;
use revendor_fetch::SourceClient;

use crate::context::Context;

/// Maximum number of bytes a release asset download may return.
const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;

/// The artifact fetched for one upstream release.
pub(in crate::commands) struct Fetched {
    /// Target semantic version.
    pub(in crate::commands) version: semver::Version,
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

pub(in crate::commands) async fn fetch(
    source: &dyn SourceClient,
    component: &Component,
    version: &semver::Version,
    tag: &str,
) -> miette::Result<Fetched> {
    let repository = Context::repository(component).into_diagnostic()?;
    let release_url = Some(format!(
        "https://github.com/{}/releases/tag/{tag}",
        component.repository
    ));
    match &component.source {
        Source::ReleaseAsset { asset } => {
            let release = source.release(&repository, tag).await.into_diagnostic()?;
            let asset = render(asset, &version.to_string(), &version.to_string());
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
            let digest = info
                .digest
                .as_ref()
                .map_or_else(|| format!("sha256:{}", sha256_hex(&bytes)), Clone::clone);
            let digest_kind = if info.digest.is_some() {
                DigestKind::Asset
            } else {
                DigestKind::Computed
            };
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
            let actual = git_blob_sha1(&bytes);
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
                digest: format!("sha256:{}", sha256_hex(&bytes)),
                digest_kind: DigestKind::GitBlob,
                source_ref: format!("git-blob:{blob_sha}"),
                bytes,
                release_url,
            })
        }
    }
}
