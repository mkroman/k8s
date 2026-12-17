//! Lossless OCI image references and update policies.

use std::fmt::{Display, Formatter, Result as FmtResult};
use std::str::FromStr;

use thiserror::Error;

use crate::digest::{Digest, DigestError};
use crate::validation::{contains_expression, is_single_line_token};

/// A validated OCI image tag.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ImageTag(String);

impl ImageTag {
    /// Parses and validates an OCI tag.
    ///
    /// Tags must be 1-128 characters, start with an ASCII alphanumeric or
    /// underscore, and otherwise contain only ASCII alphanumerics, `.`, `_`,
    /// or `-`.
    ///
    /// # Errors
    ///
    /// Returns [`ImageTagError`] for empty, templated, overlong, or malformed
    /// tags.
    pub fn parse(value: &str) -> Result<Self, ImageTagError> {
        if value.is_empty() {
            return Err(ImageTagError::Empty);
        }
        if contains_expression(value) {
            return Err(ImageTagError::Expression {
                value: value.to_owned(),
            });
        }
        if value.len() > 128 {
            return Err(ImageTagError::TooLong {
                value: value.to_owned(),
            });
        }
        let mut bytes = value.bytes();
        let first = bytes.next().ok_or(ImageTagError::Empty)?;
        if !(first.is_ascii_alphanumeric() || first == b'_') {
            return Err(ImageTagError::Character {
                value: value.to_owned(),
            });
        }
        if !bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')) {
            return Err(ImageTagError::Character {
                value: value.to_owned(),
            });
        }
        Ok(Self(value.to_owned()))
    }

    /// Returns the tag text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for ImageTag {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for ImageTag {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl FromStr for ImageTag {
    type Err = ImageTagError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// Errors raised while validating an OCI tag.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[must_use]
pub enum ImageTagError {
    /// The tag was empty.
    #[error("image tag must not be empty")]
    Empty,
    /// The tag contained a template expression.
    #[error("image tag {value:?} contains a template expression")]
    Expression {
        /// The offending tag.
        value: String,
    },
    /// The tag exceeded the OCI length limit.
    #[error("image tag {value:?} exceeds 128 characters")]
    TooLong {
        /// The offending tag.
        value: String,
    },
    /// The tag contained a character outside the OCI tag grammar.
    #[error("image tag {value:?} is not a valid OCI tag")]
    Character {
        /// The offending tag.
        value: String,
    },
}

/// An OCI image reference with its original registry/repository spelling.
///
/// Parsing preserves the user's spelling (`busybox` stays `busybox`, not
/// `docker.io/library/busybox`) while [`Self::canonical_repository`] and
/// [`Self::canonical_identity`] provide Docker Hub canonical identities for
/// matching.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OciReference {
    registry: Option<String>,
    repository: String,
    tag: Option<ImageTag>,
    digest: Option<Digest>,
}

impl OciReference {
    /// Parses an image reference with optional tag and digest.
    ///
    /// Supported forms include `repo`, `repo:tag`, `repo@sha256:...`,
    /// `repo:tag@sha256:...`, `registry:port/org/repo:tag`, and Docker Hub
    /// shorthand such as `library/busybox` or `renovate/renovate`.
    ///
    /// # Errors
    ///
    /// Returns [`OciReferenceError`] for invalid tags, digests, registries,
    /// repositories, whitespace, or template expressions.
    pub fn parse(value: &str) -> Result<Self, OciReferenceError> {
        if value.is_empty() {
            return Err(OciReferenceError::Empty);
        }
        if value.trim() != value || !is_single_line_token(value) {
            return Err(OciReferenceError::Whitespace {
                value: value.to_owned(),
            });
        }
        if contains_expression(value) {
            return Err(OciReferenceError::Expression {
                value: value.to_owned(),
            });
        }
        if value.matches('@').count() > 1 {
            return Err(OciReferenceError::MultipleDigests {
                value: value.to_owned(),
            });
        }
        let (name_and_tag, digest) = if let Some((name, digest_text)) = value.split_once('@') {
            if name.is_empty() {
                return Err(OciReferenceError::MissingRepository {
                    value: value.to_owned(),
                });
            }
            let digest =
                Digest::parse(digest_text).map_err(|source| OciReferenceError::Digest {
                    value: value.to_owned(),
                    source,
                })?;
            (name, Some(digest))
        } else {
            (value, None)
        };

        let last_slash = name_and_tag.rfind('/');
        let tag_search_start = last_slash.map_or(0, |index| index + 1);
        let (name, tag) = if let Some(relative) = name_and_tag[tag_search_start..].find(':') {
            let colon = tag_search_start + relative;
            let tag_text = &name_and_tag[colon + 1..];
            if name_and_tag[..colon].is_empty() {
                return Err(OciReferenceError::MissingRepository {
                    value: value.to_owned(),
                });
            }
            let tag = ImageTag::parse(tag_text).map_err(|source| OciReferenceError::Tag {
                value: value.to_owned(),
                source,
            })?;
            (&name_and_tag[..colon], Some(tag))
        } else {
            (name_and_tag, None)
        };
        if name.is_empty() {
            return Err(OciReferenceError::MissingRepository {
                value: value.to_owned(),
            });
        }

        let (registry, repository) = if let Some(slash) = name.find('/') {
            let first = &name[..slash];
            let rest = &name[slash + 1..];
            if first.is_empty() || rest.is_empty() {
                return Err(OciReferenceError::Repository {
                    value: value.to_owned(),
                    reason: "empty registry or repository segment",
                });
            }
            if first.contains('.') || first.contains(':') || first == "localhost" {
                validate_registry(first).map_err(|reason| OciReferenceError::Registry {
                    value: first.to_owned(),
                    reason,
                })?;
                (Some(first.to_owned()), rest)
            } else {
                (None, name)
            }
        } else {
            (None, name)
        };
        validate_repository(repository).map_err(|reason| OciReferenceError::Repository {
            value: repository.to_owned(),
            reason,
        })?;
        Ok(Self {
            registry,
            repository: repository.to_owned(),
            tag,
            digest,
        })
    }

    /// Returns the registry spelling as written, or `None` when omitted.
    #[must_use]
    pub fn registry_spelling(&self) -> Option<&str> {
        self.registry.as_deref()
    }

    /// Returns the repository path spelling without the registry.
    #[must_use]
    pub fn repository_path_spelling(&self) -> &str {
        &self.repository
    }

    /// Returns the repository spelling including the registry when present.
    #[must_use]
    pub fn repository_spelling(&self) -> String {
        self.registry.as_ref().map_or_else(
            || self.repository.clone(),
            |registry| format!("{registry}/{}", self.repository),
        )
    }

    /// Returns the tag, when present.
    #[must_use]
    pub const fn tag(&self) -> Option<&ImageTag> {
        self.tag.as_ref()
    }

    /// Returns the digest, when present.
    #[must_use]
    pub const fn digest(&self) -> Option<&Digest> {
        self.digest.as_ref()
    }

    /// Returns the canonical Docker Hub registry name.
    ///
    /// The default HTTPS port `:443` is dropped before lowercasing and Docker
    /// Hub alias normalization, so `docker.io:443/nginx`,
    /// `index.docker.io:443/library/nginx`, and `registry-1.docker.io/nginx` all
    /// canonicalize to `docker.io`. A non-Docker-Hub registry keeps its
    /// canonical lowercase host without a default `:443` port.
    #[must_use]
    pub fn canonical_registry(&self) -> String {
        let spelling = self.registry.as_deref().unwrap_or("docker.io");
        let spelling = strip_default_https_port(spelling);
        let lower = spelling.to_ascii_lowercase();
        match lower.as_str() {
            "index.docker.io" | "registry-1.docker.io" => "docker.io".to_owned(),
            _ => lower,
        }
    }

    /// Returns `registry/repository` with Docker Hub `library/` normalization.
    #[must_use]
    pub fn canonical_repository(&self) -> String {
        let registry = self.canonical_registry();
        if registry == "docker.io" && !self.repository.contains('/') {
            format!("docker.io/library/{}", self.repository)
        } else {
            format!("{registry}/{}", self.repository)
        }
    }

    /// Returns the canonical reference including tag and digest.
    #[must_use]
    pub fn canonical_identity(&self) -> String {
        let mut identity = self.canonical_repository();
        if let Some(tag) = &self.tag {
            identity.push(':');
            identity.push_str(tag.as_str());
        }
        if let Some(digest) = &self.digest {
            identity.push('@');
            identity.push_str(digest.as_str());
        }
        identity
    }

    /// Renders the full reference preserving registry/repository spelling.
    #[must_use]
    pub fn render_full(&self) -> String {
        let mut rendered = self.render_repository();
        if let Some(tag) = &self.tag {
            rendered.push(':');
            rendered.push_str(tag.as_str());
        }
        if let Some(digest) = &self.digest {
            rendered.push('@');
            rendered.push_str(digest.as_str());
        }
        rendered
    }

    /// Renders only the repository spelling.
    #[must_use]
    pub fn render_repository(&self) -> String {
        self.repository_spelling()
    }

    /// Renders repository plus optional tag without a digest.
    #[must_use]
    pub fn render_repository_with_tag(&self) -> String {
        let mut rendered = self.render_repository();
        if let Some(tag) = &self.tag {
            rendered.push(':');
            rendered.push_str(tag.as_str());
        }
        rendered
    }

    /// Renders `repo:tag`, rejecting a reference without a tag.
    ///
    /// # Errors
    ///
    /// Returns [`OciReferenceError::MissingTag`] when no tag is present.
    pub fn render_tag_only(&self) -> Result<String, OciReferenceError> {
        let tag = self
            .tag
            .as_ref()
            .ok_or_else(|| OciReferenceError::MissingTag {
                reference: self.render_full(),
            })?;
        Ok(format!("{}:{tag}", self.render_repository()))
    }

    /// Renders only the `sha256:...` digest token.
    ///
    /// # Errors
    ///
    /// Returns [`OciReferenceError::MissingDigest`] when no digest is present.
    pub fn render_digest(&self) -> Result<String, OciReferenceError> {
        self.digest
            .as_ref()
            .map(ToString::to_string)
            .ok_or_else(|| OciReferenceError::MissingDigest {
                reference: self.render_full(),
            })
    }

    /// Renders `repo@digest`, rejecting a reference without a digest.
    ///
    /// # Errors
    ///
    /// Returns [`OciReferenceError::MissingDigest`] when no digest is present.
    pub fn render_digest_only(&self) -> Result<String, OciReferenceError> {
        let digest = self
            .digest
            .as_ref()
            .ok_or_else(|| OciReferenceError::MissingDigest {
                reference: self.render_full(),
            })?;
        Ok(format!("{}@{digest}", self.render_repository()))
    }

    /// Returns a copy with a new tag, preserving repository spelling and digest.
    #[must_use]
    pub fn with_tag(&self, tag: ImageTag) -> Self {
        let mut next = self.clone();
        next.tag = Some(tag);
        next
    }

    /// Returns a copy with a new digest, preserving repository spelling and tag.
    #[must_use]
    pub fn with_digest(&self, digest: Digest) -> Self {
        let mut next = self.clone();
        next.digest = Some(digest);
        next
    }

    /// Returns a copy without a tag.
    #[must_use]
    pub fn without_tag(&self) -> Self {
        let mut next = self.clone();
        next.tag = None;
        next
    }

    /// Returns a copy without a digest.
    #[must_use]
    pub fn without_digest(&self) -> Self {
        let mut next = self.clone();
        next.digest = None;
        next
    }

    /// Applies a tag/digest pin policy while preserving repository spelling.
    ///
    /// # Errors
    ///
    /// Returns [`ImageUpdateError`] when a shape-changing policy would remove
    /// an existing tag or digest without explicit permission.
    pub fn apply_update(&self, update: &ImageUpdate) -> Result<Self, ImageUpdateError> {
        match update {
            ImageUpdate::TagOnly {
                tag,
                allow_remove_digest,
            } => {
                if self.digest.is_some() && !allow_remove_digest {
                    return Err(ImageUpdateError::TagOnlyWithDigest {
                        reference: self.render_full(),
                    });
                }
                Ok(Self {
                    registry: self.registry.clone(),
                    repository: self.repository.clone(),
                    tag: Some(tag.clone()),
                    digest: None,
                })
            }
            ImageUpdate::TagAndDigest { tag, digest } => Ok(Self {
                registry: self.registry.clone(),
                repository: self.repository.clone(),
                tag: Some(tag.clone()),
                digest: Some(digest.clone()),
            }),
            ImageUpdate::DigestOnly {
                digest,
                allow_remove_tag,
            } => {
                if self.tag.is_some() && !allow_remove_tag {
                    return Err(ImageUpdateError::DigestOnlyWithTag {
                        reference: self.render_full(),
                    });
                }
                Ok(Self {
                    registry: self.registry.clone(),
                    repository: self.repository.clone(),
                    tag: None,
                    digest: Some(digest.clone()),
                })
            }
        }
    }
}

impl Display for OciReference {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        formatter.write_str(&self.render_full())
    }
}

impl FromStr for OciReference {
    type Err = OciReferenceError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// A closed image pin policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageUpdate {
    /// Pin `repo:tag`; removing an existing digest requires explicit permission.
    TagOnly {
        /// New tag.
        tag: ImageTag,
        /// Whether an existing digest may be dropped.
        allow_remove_digest: bool,
    },
    /// Pin `repo:tag@digest`.
    TagAndDigest {
        /// New tag.
        tag: ImageTag,
        /// New digest.
        digest: Digest,
    },
    /// Pin `repo@digest`; removing an existing tag requires explicit permission.
    DigestOnly {
        /// New digest.
        digest: Digest,
        /// Whether an existing tag may be dropped.
        allow_remove_tag: bool,
    },
}

impl ImageUpdate {
    /// Builds a tag-only update that refuses to drop an existing digest.
    #[must_use]
    pub const fn tag_only(tag: ImageTag) -> Self {
        Self::TagOnly {
            tag,
            allow_remove_digest: false,
        }
    }

    /// Builds a tag-and-digest update.
    #[must_use]
    pub const fn tag_and_digest(tag: ImageTag, digest: Digest) -> Self {
        Self::TagAndDigest { tag, digest }
    }

    /// Builds a digest-only update that refuses to drop an existing tag.
    #[must_use]
    pub const fn digest_only(digest: Digest) -> Self {
        Self::DigestOnly {
            digest,
            allow_remove_tag: false,
        }
    }

    /// Returns the policy shape name used in diagnostics.
    #[must_use]
    pub const fn shape_name(&self) -> &'static str {
        match self {
            Self::TagOnly { .. } => "tag-only",
            Self::TagAndDigest { .. } => "tag+digest",
            Self::DigestOnly { .. } => "digest-only",
        }
    }
}

/// Errors raised while parsing an OCI image reference.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[must_use]
pub enum OciReferenceError {
    /// The reference was empty.
    #[error("image reference must not be empty")]
    Empty,
    /// The reference contained whitespace or control characters.
    #[error("image reference {value:?} contains whitespace or control characters")]
    Whitespace {
        /// Offending reference.
        value: String,
    },
    /// The reference contained a template expression.
    #[error("image reference {value:?} contains a template expression")]
    Expression {
        /// Offending reference.
        value: String,
    },
    /// The reference had more than one `@`.
    #[error("image reference {value:?} contains multiple digests")]
    MultipleDigests {
        /// Offending reference.
        value: String,
    },
    /// The reference had no repository name.
    #[error("image reference {value:?} needs a repository")]
    MissingRepository {
        /// Offending reference.
        value: String,
    },
    /// The tag was invalid.
    #[error("image reference {value:?} has an invalid tag: {source}")]
    Tag {
        /// Offending reference.
        value: String,
        /// Underlying tag error.
        #[source]
        source: ImageTagError,
    },
    /// The digest was invalid.
    #[error("image reference {value:?} has an invalid digest: {source}")]
    Digest {
        /// Offending reference.
        value: String,
        /// Underlying digest error.
        #[source]
        source: DigestError,
    },
    /// The registry host or port was invalid.
    #[error("registry {value:?} is invalid: {reason}")]
    Registry {
        /// Offending registry.
        value: String,
        /// Why it was rejected.
        reason: &'static str,
    },
    /// The repository path was invalid.
    #[error("repository {value:?} is invalid: {reason}")]
    Repository {
        /// Offending repository.
        value: String,
        /// Why it was rejected.
        reason: &'static str,
    },
    /// A tag-only render was requested without a tag.
    #[error("image reference {reference:?} has no tag")]
    MissingTag {
        /// Reference missing a tag.
        reference: String,
    },
    /// A digest-only render was requested without a digest.
    #[error("image reference {reference:?} has no digest")]
    MissingDigest {
        /// Reference missing a digest.
        reference: String,
    },
}

/// Errors raised while applying a shape-specific image update.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[must_use]
pub enum ImageUpdateError {
    /// Tag-only update would remove an existing digest without permission.
    #[error("tag-only update would remove embedded digest from {reference:?}")]
    TagOnlyWithDigest {
        /// Current reference.
        reference: String,
    },
    /// Digest-only update would remove an existing tag without permission.
    #[error("digest-only update would remove tag from {reference:?}")]
    DigestOnlyWithTag {
        /// Current reference.
        reference: String,
    },
}

fn strip_default_https_port(registry: &str) -> &str {
    let Some((host, port)) = registry.rsplit_once(':') else {
        return registry;
    };
    if !host.is_empty() && port.parse::<u16>() == Ok(443) {
        host
    } else {
        registry
    }
}

fn validate_registry(registry: &str) -> Result<(), &'static str> {
    if registry.is_empty() {
        return Err("registry is empty");
    }
    let (host, port) = if let Some(rest) = registry.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return Err("unclosed IPv6 host bracket");
        };
        let host = &rest[..end];
        let after = &rest[end + 1..];
        let port = if after.is_empty() {
            None
        } else if let Some(port) = after.strip_prefix(':') {
            Some(port)
        } else {
            return Err("unexpected characters after IPv6 host");
        };
        (host, port)
    } else if let Some((host, port)) = registry.split_once(':') {
        if port.contains(':') {
            return Err("registry has multiple ports");
        }
        (host, Some(port))
    } else {
        (registry, None)
    };
    if host.is_empty() {
        return Err("registry host is empty");
    }
    if registry.starts_with('[') {
        if !host
            .chars()
            .all(|character| character.is_ascii_hexdigit() || matches!(character, ':' | '.'))
        {
            return Err("invalid IPv6 host");
        }
    } else {
        for label in host.split('.') {
            if label.is_empty() {
                return Err("empty host label");
            }
            if label.starts_with('-') || label.ends_with('-') {
                return Err("host label starts or ends with '-'");
            }
            if !label
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '-')
            {
                return Err("invalid registry host character");
            }
        }
    }
    if let Some(port) = port {
        if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("registry port is not numeric");
        }
        let value: u16 = port.parse().map_err(|_| "registry port is out of range")?;
        if value == 0 {
            return Err("registry port must not be zero");
        }
    }
    Ok(())
}

fn validate_repository(repository: &str) -> Result<(), &'static str> {
    if repository.is_empty() {
        return Err("repository is empty");
    }
    for segment in repository.split('/') {
        if segment.is_empty() {
            return Err("empty repository path segment");
        }
        let first = segment.as_bytes()[0];
        let last = segment.as_bytes()[segment.len() - 1];
        let is_separator = |byte: u8| matches!(byte, b'.' | b'_' | b'-');
        if is_separator(first) || is_separator(last) {
            return Err("repository segment starts or ends with a separator");
        }
        if !segment
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || is_separator(byte))
        {
            return Err("repository segment contains an invalid character");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{ImageTag, ImageUpdate, OciReference};
    use crate::digest::Digest;

    const DIGEST_HEX: &str = "66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4";
    const DIGEST: &str = "sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4";

    #[test]
    fn parses_supported_reference_forms() {
        let reference = OciReference::parse("ghcr.io/immich-app/immich-server:v3.1.0@sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4")
            .expect("reference");
        assert_eq!(reference.registry_spelling(), Some("ghcr.io"));
        assert_eq!(
            reference.repository_path_spelling(),
            "immich-app/immich-server"
        );
        assert_eq!(reference.tag().map(ImageTag::as_str), Some("v3.1.0"));
        assert_eq!(reference.digest().map(Digest::as_str), Some(DIGEST));
        assert_eq!(
            reference.render_full(),
            "ghcr.io/immich-app/immich-server:v3.1.0@sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4"
        );

        let port = OciReference::parse("localhost:5000/team/app:1.2.3").expect("port reference");
        assert_eq!(port.registry_spelling(), Some("localhost:5000"));
        assert_eq!(port.repository_path_spelling(), "team/app");
        assert_eq!(port.tag().map(ImageTag::as_str), Some("1.2.3"));

        let bare = OciReference::parse("busybox:1.37.0").expect("bare reference");
        assert_eq!(bare.registry_spelling(), None);
        assert_eq!(bare.repository_path_spelling(), "busybox");
        assert_eq!(bare.canonical_registry(), "docker.io");
        assert_eq!(bare.canonical_repository(), "docker.io/library/busybox");
    }

    #[test]
    fn canonicalizes_docker_hub_identity_without_changing_spelling() {
        let short = OciReference::parse("busybox:1.37.0").expect("short");
        let library = OciReference::parse("library/busybox:1.37.0").expect("library");
        let explicit = OciReference::parse("docker.io/busybox:1.37.0").expect("explicit");
        let index = OciReference::parse("index.docker.io/library/busybox:1.37.0").expect("index");
        assert_eq!(
            short.canonical_identity(),
            "docker.io/library/busybox:1.37.0"
        );
        assert_eq!(library.canonical_identity(), short.canonical_identity());
        assert_eq!(explicit.canonical_identity(), short.canonical_identity());
        assert_eq!(index.canonical_identity(), short.canonical_identity());
        assert_eq!(short.render_full(), "busybox:1.37.0");
        assert_eq!(library.render_full(), "library/busybox:1.37.0");
        assert_eq!(explicit.render_full(), "docker.io/busybox:1.37.0");
        assert_eq!(
            index.render_full(),
            "index.docker.io/library/busybox:1.37.0"
        );
    }

    #[test]
    fn canonicalizes_registry_aliases_with_and_without_default_https_port() {
        let digest = format!("sha256:{DIGEST_HEX}");
        let cases = [
            ("nginx", "docker.io", "docker.io/library/nginx", "nginx"),
            (
                "library/nginx",
                "docker.io",
                "docker.io/library/nginx",
                "library/nginx",
            ),
            (
                "docker.io/nginx",
                "docker.io",
                "docker.io/library/nginx",
                "docker.io/nginx",
            ),
            (
                "docker.io:443/nginx",
                "docker.io",
                "docker.io/library/nginx",
                "docker.io:443/nginx",
            ),
            (
                "index.docker.io/library/nginx",
                "docker.io",
                "docker.io/library/nginx",
                "index.docker.io/library/nginx",
            ),
            (
                "index.docker.io:443/library/nginx",
                "docker.io",
                "docker.io/library/nginx",
                "index.docker.io:443/library/nginx",
            ),
            (
                "registry-1.docker.io/library/nginx",
                "docker.io",
                "docker.io/library/nginx",
                "registry-1.docker.io/library/nginx",
            ),
            (
                "registry-1.docker.io:443/library/nginx",
                "docker.io",
                "docker.io/library/nginx",
                "registry-1.docker.io:443/library/nginx",
            ),
            (
                "ghcr.io/org/app",
                "ghcr.io",
                "ghcr.io/org/app",
                "ghcr.io/org/app",
            ),
            (
                "GHCR.IO:443/org/app",
                "ghcr.io",
                "ghcr.io/org/app",
                "GHCR.IO:443/org/app",
            ),
            (
                "registry.example.com:443/org/app",
                "registry.example.com",
                "registry.example.com/org/app",
                "registry.example.com:443/org/app",
            ),
            (
                "localhost:443/org/app",
                "localhost",
                "localhost/org/app",
                "localhost:443/org/app",
            ),
        ];
        for (input, registry, repository, rendered) in cases {
            let reference =
                OciReference::parse(input).unwrap_or_else(|error| panic!("{input}: {error}"));
            assert_eq!(reference.canonical_registry(), registry, "{input}");
            assert_eq!(reference.canonical_repository(), repository, "{input}");
            assert_eq!(reference.render_repository(), rendered, "{input}");
        }

        let pinned = OciReference::parse(&format!("docker.io:443/nginx:1.37.0@{digest}"))
            .expect("tag and digest with default port");
        assert_eq!(pinned.registry_spelling(), Some("docker.io:443"));
        assert_eq!(pinned.tag().map(ImageTag::as_str), Some("1.37.0"));
        assert_eq!(pinned.digest().map(Digest::as_str), Some(digest.as_str()));
        assert_eq!(
            pinned.render_full(),
            format!("docker.io:443/nginx:1.37.0@{digest}")
        );
        assert_eq!(
            pinned.canonical_identity(),
            format!("docker.io/library/nginx:1.37.0@{digest}")
        );
    }

    #[test]
    fn edits_tag_and_digest_preserving_repository_spelling() {
        let reference = OciReference::parse("mirror.gcr.io/library/busybox")
            .expect("reference")
            .with_tag(ImageTag::parse("1.38.0").expect("tag"))
            .with_digest(Digest::parse(DIGEST).expect("digest"));
        assert_eq!(
            reference.render_full(),
            format!("mirror.gcr.io/library/busybox:1.38.0@{DIGEST}")
        );
        let tag_only = reference
            .apply_update(&ImageUpdate::TagOnly {
                tag: ImageTag::parse("1.39.0").expect("tag"),
                allow_remove_digest: true,
            })
            .expect("update");
        assert_eq!(
            tag_only.render_full(),
            "mirror.gcr.io/library/busybox:1.39.0"
        );
        let digest_only = reference
            .apply_update(&ImageUpdate::DigestOnly {
                digest: Digest::parse(DIGEST).expect("digest"),
                allow_remove_tag: true,
            })
            .expect("update");
        assert_eq!(
            digest_only.render_full(),
            format!("mirror.gcr.io/library/busybox@{DIGEST}")
        );
    }

    #[test]
    fn tag_only_with_embedded_digest_fails_closed_unless_allowed() {
        let reference = OciReference::parse(&format!("busybox:1.37.0@{DIGEST}")).expect("ref");
        let denied = reference
            .apply_update(&ImageUpdate::tag_only(
                ImageTag::parse("1.38.0").expect("tag"),
            ))
            .expect_err("digest removal denied");
        assert!(
            denied
                .to_string()
                .contains("tag-only update would remove embedded digest")
        );
    }

    #[test]
    fn rejects_invalid_references_tags_digests_and_expressions() {
        for value in [
            "",
            " busybox:1",
            "busybox:${TAG}",
            "ghcr.io/app/image:${{ github.sha }}",
            "busybox:",
            "busybox@sha256:abc",
            "busybox:bad tag",
            "busybox:1.0.0@sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4@sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4",
            "ghcr.io:notaport/app/image:1.0.0",
            "ghcr.io/App/Image:1.0.0",
            "ghcr.io/app//image:1.0.0",
            "-bad:1.0.0",
            "busybox:.bad",
        ] {
            assert!(OciReference::parse(value).is_err(), "{value:?} must fail");
        }
        assert!(ImageTag::parse("bad tag").is_err());
        assert!(ImageTag::parse("${TAG}").is_err());
    }

    #[test]
    fn renders_tag_only_repository_and_digest_variants() {
        let reference = OciReference::parse(&format!("docker.io/library/busybox:1.2.3@{DIGEST}"))
            .expect("reference");
        assert_eq!(reference.render_repository(), "docker.io/library/busybox");
        assert_eq!(
            reference.render_tag_only().expect("tag"),
            "docker.io/library/busybox:1.2.3"
        );
        assert_eq!(
            reference.render_digest_only().expect("digest"),
            format!("docker.io/library/busybox@{DIGEST}")
        );
        assert_eq!(reference.render_digest().expect("digest token"), DIGEST);
        assert_eq!(
            reference.render_repository_with_tag(),
            "docker.io/library/busybox:1.2.3"
        );
    }
}
