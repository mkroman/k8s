//! Where a live dependency's versions come from.

use serde::{Deserialize, Serialize};

use super::CatalogError;

/// Version source for a live dependency declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum DependencySource {
    /// Versions come from GitHub releases in `repository`.
    #[serde(rename = "github.release")]
    GitHubRelease {
        /// Repository in `owner/name` form.
        repository: String,
        /// Tag template containing exactly one `{version}` placeholder.
        tag: String,
    },
    /// Versions come from GitHub tags in `repository`.
    #[serde(rename = "github.tags")]
    GitHubTags {
        /// Repository in `owner/name` form.
        repository: String,
        /// Tag template containing exactly one `{version}` placeholder.
        tag: String,
    },
}

impl DependencySource {
    /// Returns the repository in `owner/name` form.
    #[must_use]
    pub fn repository(&self) -> &str {
        match self {
            Self::GitHubRelease { repository, .. } | Self::GitHubTags { repository, .. } => {
                repository
            }
        }
    }

    /// Returns the tag template containing the `{version}` placeholder.
    #[must_use]
    pub fn tag_template(&self) -> &str {
        match self {
            Self::GitHubRelease { tag, .. } | Self::GitHubTags { tag, .. } => tag,
        }
    }

    pub(super) fn validate(&self) -> Result<(), CatalogError> {
        if !valid_repository(self.repository()) {
            return Err(CatalogError::InvalidDependencyRepository {
                repository: self.repository().to_owned(),
            });
        }
        if !valid_tag_template(self.tag_template()) {
            return Err(CatalogError::InvalidDependencyTagTemplate {
                tag: self.tag_template().to_owned(),
            });
        }
        Ok(())
    }
}

fn valid_repository(repository: &str) -> bool {
    let Some((owner, name)) = repository.split_once('/') else {
        return false;
    };
    valid_repository_segment(owner) && valid_repository_segment(name)
}

fn valid_repository_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
}

fn valid_tag_template(tag: &str) -> bool {
    tag.matches("{version}").count() == 1
        && tag.matches('{').count() == 1
        && tag.matches('}').count() == 1
        && !tag
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
}

#[cfg(test)]
mod tests {
    use super::DependencySource;
    use crate::catalog::CatalogError;

    #[test]
    fn parses_both_source_kinds() {
        let release: DependencySource = toml::from_str(
            "kind = \"github.release\"\nrepository = \"owner/name\"\ntag = \"v{version}\"\n",
        )
        .expect("release source parses");
        assert_eq!(release.repository(), "owner/name");
        assert_eq!(release.tag_template(), "v{version}");
        assert!(release.validate().is_ok());

        let tags: DependencySource = toml::from_str(
            "kind = \"github.tags\"\nrepository = \"owner/name\"\ntag = \"{version}\"\n",
        )
        .expect("tags source parses");
        assert!(tags.validate().is_ok());

        for old in ["github-release", "github-tags", "github-tag"] {
            assert!(
                toml::from_str::<DependencySource>(&format!(
                    "kind = \"{old}\"\nrepository = \"owner/name\"\ntag = \"{{version}}\"\n"
                ))
                .is_err(),
                "old source kind {old:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_malformed_repositories_and_tag_templates() {
        for repository in [
            "owner",
            "owner/",
            "/name",
            "owner/name/extra",
            "owner/na me",
        ] {
            let source = DependencySource::GitHubRelease {
                repository: repository.to_owned(),
                tag: "v{version}".to_owned(),
            };
            assert!(
                matches!(
                    source.validate(),
                    Err(CatalogError::InvalidDependencyRepository { .. })
                ),
                "repository {repository:?} must be rejected"
            );
        }
        for tag in [
            "v1",
            "v{version}{version}",
            "v{version}-{other}",
            "v{version} x",
        ] {
            let source = DependencySource::GitHubTags {
                repository: "owner/name".to_owned(),
                tag: tag.to_owned(),
            };
            assert!(
                matches!(
                    source.validate(),
                    Err(CatalogError::InvalidDependencyTagTemplate { .. })
                ),
                "tag template {tag:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_unknown_fields() {
        assert!(
            toml::from_str::<DependencySource>(
                "kind = \"github.release\"\nrepository = \"owner/name\"\ntag = \"v{version}\"\nextra = true\n"
            )
            .is_err()
        );
    }

    #[test]
    fn serializes_dotted_source_kinds() {
        for (kind, source) in [
            (
                "github.release",
                DependencySource::GitHubRelease {
                    repository: "owner/name".to_owned(),
                    tag: "v{version}".to_owned(),
                },
            ),
            (
                "github.tags",
                DependencySource::GitHubTags {
                    repository: "owner/name".to_owned(),
                    tag: "{version}".to_owned(),
                },
            ),
        ] {
            let text = toml::to_string(&source).expect("serialises");
            assert!(
                text.contains(&format!("kind = \"{kind}\"")),
                "source {kind:?} serialized as {text:?}"
            );
            let parsed: DependencySource = toml::from_str(&text).expect("parses");
            assert_eq!(parsed, source);
        }
    }
}
