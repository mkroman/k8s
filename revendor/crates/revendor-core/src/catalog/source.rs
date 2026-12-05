//! Where vendored bytes come from, and the checks they must pass.

use serde::Deserialize;

/// Where the vendored bytes come from.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Source {
    /// A release asset, downloaded by immutable asset id.
    ReleaseAsset {
        /// Asset file name, for example `bundle.yaml`.
        asset: String,
    },
    /// A file from the repository tree at the release tag.
    GitFile {
        /// Repository-relative path, for example `manifests/install.yaml`.
        path: String,
    },
}

/// A substring that must appear in the downloaded file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assertion {
    /// Template rendered with `{version}` and `{current_version}`.
    pub text: String,
    /// Exact number of occurrences expected.
    #[serde(default = "default_count")]
    pub count: usize,
}

/// An upstream precondition checked before an update is proposed.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Preflight {
    /// The tag must exist in a public quay repository.
    QuayTag {
        /// Repository name below `quay.io/`, for example `owner/name`.
        repository: String,
        /// Tag template rendered with `{version}`.
        tag: String,
    },
}

const fn default_count() -> usize {
    1
}
