//! One vendored component and how its version bumps are classified.

use std::path::Path;

use serde::Deserialize;
use thiserror::Error;

use crate::catalog::{Assertion, Edit, Preflight, Settings, Source, SourcePlatform};
use crate::duration;
use crate::error::Result;
use crate::path;
use crate::version::Breaking;

/// The version placeholder in [`Component::file`].
const VERSION_PLACEHOLDER: &str = "{version}";
/// The name placeholder in [`Component::commit_template`].
const NAME_PLACEHOLDER: &str = "{name}";

/// One vendored component.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    /// Stable component name, also the lock file stem.
    pub name: String,
    /// Human-readable description shown in reports.
    pub description: Option<String>,
    /// Platform-specific repository locator, for example `owner/name`.
    pub repository: String,
    /// Upstream protocol family. Existing catalogues default to GitHub.
    #[serde(default = "default_platform")]
    pub platform: SourcePlatform,
    /// Prefix stripped from release tags before semver parsing.
    #[serde(default = "default_tag_prefix")]
    pub tag_prefix: String,
    /// Repository-relative path template, for example `install-v{version}.yaml`.
    pub file: String,
    /// Files that reference the vendored file and must be rewritten.
    #[serde(default)]
    pub references: Vec<String>,
    /// Glob patterns owned by this component, for stray-file detection.
    #[serde(default)]
    pub owned: Vec<String>,
    /// `mise` task names run after an update.
    #[serde(default)]
    pub validate: Vec<String>,
    /// How a version bump is classified as breaking.
    #[serde(default)]
    pub breaking: Breaking,
    /// Per-component cooldown override.
    pub min_age: Option<String>,
    /// Commit and pull request title template.
    #[serde(default = "default_commit_template")]
    pub commit_template: String,
    /// Where the bytes come from.
    pub source: Source,
    /// Substrings that must be present in the downloaded file.
    #[serde(default)]
    pub assertions: Vec<Assertion>,
    /// In-place edits applied to hand-written files.
    #[serde(default)]
    pub edits: Vec<Edit>,
    /// An upstream existence check that must pass before an update is ready.
    pub preflight: Option<Preflight>,
}

impl Component {
    pub(super) fn validate(&self) -> Result<()> {
        if !super::valid_dependency_name(&self.name) {
            return Err(ComponentError::InvalidName {
                component: self.name.clone(),
            }
            .into());
        }
        if self.repository.trim().is_empty() {
            return Err(ComponentError::EmptyRepository {
                component: self.name.clone(),
            }
            .into());
        }
        if self.platform == SourcePlatform::GitHub && self.repository.split('/').count() != 2 {
            return Err(ComponentError::InvalidRepository {
                component: self.name.clone(),
                repository: self.repository.clone(),
            }
            .into());
        }
        if !self.file.contains(VERSION_PLACEHOLDER) {
            return Err(ComponentError::MissingVersionPlaceholder {
                component: self.name.clone(),
            }
            .into());
        }
        path::safe_join(
            Path::new("/"),
            &self.file.replace(VERSION_PLACEHOLDER, "0.0.0"),
        )?;
        for reference in &self.references {
            path::safe_join(Path::new("/"), reference)?;
        }
        for pattern in &self.owned {
            if !path::valid_path_pattern(pattern) {
                return Err(ComponentError::InvalidOwnedPattern {
                    component: self.name.clone(),
                    pattern: pattern.clone(),
                }
                .into());
            }
        }
        for edit in &self.edits {
            edit.validate()?;
        }
        for task in &self.validate {
            if task.is_empty()
                || !task.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, ':' | '.' | '_' | '-')
                })
            {
                return Err(ComponentError::InvalidValidationTask {
                    component: self.name.clone(),
                    task: task.clone(),
                }
                .into());
            }
        }
        if let Some(min_age) = &self.min_age {
            duration::parse_duration(min_age)?;
        }
        match &self.source {
            Source::ReleaseAsset { asset } => {
                if asset.is_empty() {
                    return Err(ComponentError::EmptyReleaseAsset {
                        component: self.name.clone(),
                    }
                    .into());
                }
            }
            Source::GitFile { path } => {
                path::safe_join(Path::new("/"), path)?;
            }
        }
        Ok(())
    }

    /// Renders the repository-relative file path for `version`.
    #[must_use]
    pub fn file_for(&self, version: &str) -> String {
        self.file.replace(VERSION_PLACEHOLDER, version)
    }

    /// Returns the effective cooldown in seconds.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError`](crate::CoreError) when the component or catalog
    /// default `min_age` is not a duration such as `0s`, `10m`, `3d`, or
    /// `1h30m`.
    pub fn min_age_secs(&self, defaults: &Settings) -> Result<i64> {
        let value = self.min_age.as_deref().unwrap_or(&defaults.min_age);
        Ok(duration::parse_duration(value)?)
    }

    /// Renders the commit and pull request title for `version`.
    #[must_use]
    pub fn title_for(&self, version: &str) -> String {
        self.commit_template
            .replace(NAME_PLACEHOLDER, &self.name)
            .replace(VERSION_PLACEHOLDER, version)
    }
}

/// Errors raised while validating a component or applying its configured
/// edits and references.
#[derive(Debug, Error)]
#[must_use]
pub enum ComponentError {
    /// The component name contains characters other than ASCII letters,
    /// digits, and hyphens.
    #[error("component {component}: name must contain only ASCII letters, digits and hyphens")]
    InvalidName {
        /// The offending component name.
        component: String,
    },
    /// The repository locator is empty.
    #[error("component {component}: repository locator must not be empty")]
    EmptyRepository {
        /// The component name.
        component: String,
    },
    /// A GitHub repository is not in `owner/name` form.
    #[error("component {component}: GitHub repository {repository:?} must be owner/name")]
    InvalidRepository {
        /// The component name.
        component: String,
        /// The offending repository.
        repository: String,
    },
    /// The file template has no `{version}` placeholder.
    #[error("component {component}: file template must contain {{version}}")]
    MissingVersionPlaceholder {
        /// The component name.
        component: String,
    },
    /// A validation entry is not a valid `mise` task name.
    #[error("component {component}: validation task {task:?} is not a mise task name")]
    InvalidValidationTask {
        /// The component name.
        component: String,
        /// The offending task name.
        task: String,
    },
    /// An owned glob pattern is malformed.
    #[error("component {component}: owned glob pattern {pattern:?} is invalid")]
    InvalidOwnedPattern {
        /// The component name.
        component: String,
        /// The offending owned glob pattern.
        pattern: String,
    },
    /// A release-asset source does not name an asset.
    #[error("component {component}: release-asset source needs a non-empty asset")]
    EmptyReleaseAsset {
        /// The component name.
        component: String,
    },
    /// An edit's find template matched a different number of times than
    /// configured.
    #[error(
        "component {component}: edit {find:?} matched {found} times in {path}, expected {expected}"
    )]
    EditMatchCount {
        /// The component name.
        component: String,
        /// The rendered find template.
        find: String,
        /// The edited path.
        path: String,
        /// Number of matches found.
        found: usize,
        /// Number of matches configured.
        expected: usize,
    },
    /// Applying an edit did not produce the rendered replacement.
    #[error("component {component}: edit {find:?} did not produce {replace:?}")]
    EditReplacement {
        /// The component name.
        component: String,
        /// The rendered find template.
        find: String,
        /// The rendered replace template.
        replace: String,
    },
    /// A reference file mentions the old file name a different number of
    /// times than expected.
    #[error(
        "component {component}: reference {reference} contains {name:?} {found} times, expected once"
    )]
    ReferenceCount {
        /// The component name.
        component: String,
        /// The reference file.
        reference: String,
        /// The old file name.
        name: String,
        /// Number of occurrences found.
        found: usize,
    },
}

fn default_tag_prefix() -> String {
    "v".to_owned()
}

const fn default_platform() -> SourcePlatform {
    SourcePlatform::GitHub
}

fn default_commit_template() -> String {
    "{name}: Update to v{version}".to_owned()
}

#[cfg(test)]
mod tests {
    use crate::catalog::{Component, ComponentError, Settings, SourcePlatform};
    use crate::error::CoreError;

    const MINIMAL: &str = r#"
name = "demo"
repository = "example/demo"
file = "demo/manifests/demo-v{version}.yaml"
source = { kind = "release-asset", asset = "demo.yaml" }
"#;

    fn parse(text: &str) -> Component {
        toml::from_str(text).expect("component parses")
    }

    #[test]
    fn validates_a_minimal_component() {
        let component = parse(MINIMAL);
        assert_eq!(component.platform, SourcePlatform::GitHub);
        component.validate().expect("component validates");
    }

    #[test]
    fn accepts_an_explicit_platform() {
        let text = format!("{MINIMAL}\nplatform = \"gitlab\"\n");
        let component = parse(&text);
        assert_eq!(component.platform, SourcePlatform::GitLab);
        component
            .validate()
            .expect("GitLab component should validate");
    }

    #[test]
    fn rejects_an_empty_repository() {
        let text = MINIMAL.replace("repository = \"example/demo\"", "repository = \"\"");
        assert!(
            parse(&text).validate().is_err(),
            "an empty repository locator must be rejected: {text}"
        );
    }

    #[test]
    fn rejects_a_malformed_github_repository() {
        let text = MINIMAL.replace("repository = \"example/demo\"", "repository = \"example\"");
        assert!(
            parse(&text).validate().is_err(),
            "a GitHub repository without owner/name must be rejected: {text}"
        );
    }

    #[test]
    fn rejects_an_unknown_platform() {
        let text = format!("{MINIMAL}\nplatform = \"git-hub\"\n");
        assert!(
            toml::from_str::<Component>(&text).is_err(),
            "an unknown platform name must fail to parse: {text}"
        );
    }

    #[test]
    fn rejects_invalid_names() {
        let text = MINIMAL.replace("name = \"demo\"", "name = \"Demo_1\"");
        assert!(
            parse(&text).validate().is_err(),
            "a component name with uppercase letters and underscores must be rejected: {text}"
        );
    }

    #[test]
    fn requires_a_version_placeholder() {
        let text = MINIMAL.replace("demo-v{version}.yaml", "demo.yaml");
        assert!(
            parse(&text).validate().is_err(),
            "a file template without `{{version}}` must be rejected: {text}"
        );
    }

    #[test]
    fn validates_owned_globs() {
        let valid = parse(&format!(
            "{MINIMAL}\nowned = [\"demo/manifests/demo-v*.yaml\"]\n"
        ));
        valid.validate().expect("valid owned glob");

        for pattern in ["demo/[ab]/**", "demo/{a,b}", "demo/[bad", "../escape"] {
            let invalid = parse(&format!("{MINIMAL}\nowned = [{pattern:?}]\n"));
            assert!(
                matches!(
                    invalid.validate(),
                    Err(CoreError::Component(
                        ComponentError::InvalidOwnedPattern { .. }
                    ))
                ),
                "owned pattern {pattern:?} must be rejected with a typed error"
            );
        }
    }

    #[test]
    fn min_age_defaults_to_settings() {
        let component = parse(MINIMAL);
        let defaults = Settings {
            min_age: "2h".to_owned(),
            ..Settings::default()
        };
        assert_eq!(component.min_age_secs(&defaults).expect("duration"), 7_200);
    }

    #[test]
    fn min_age_override_wins() {
        let text = format!("{MINIMAL}\nmin_age = \"30m\"\n");
        let component = parse(&text);
        assert_eq!(
            component
                .min_age_secs(&Settings::default())
                .expect("duration"),
            1_800
        );
    }

    #[test]
    fn renders_titles_and_paths() {
        let component = parse(MINIMAL);
        assert_eq!(component.title_for("1.2.3"), "demo: Update to v1.2.3");
        assert_eq!(
            component.file_for("1.2.3"),
            "demo/manifests/demo-v1.2.3.yaml"
        );
    }
}
