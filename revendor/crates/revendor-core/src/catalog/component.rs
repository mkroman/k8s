//! One vendored component and how its version bumps are classified.

use std::path::Path;

use serde::Deserialize;

use crate::catalog::{Assertion, Edit, Preflight, Settings, Source};
use crate::error::{CoreError, Result};
use crate::path::safe_join;

/// One vendored component.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    /// Stable component name, also the lock file stem.
    pub name: String,
    /// Human-readable description shown in reports.
    pub description: Option<String>,
    /// GitHub repository, `owner/name`.
    pub repository: String,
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
        if self.name.is_empty()
            || !self
                .name
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '-')
        {
            return Err(CoreError::Component {
                component: self.name.clone(),
                message: "name must contain only ASCII letters, digits and hyphens".to_owned(),
            });
        }
        if self.repository.split('/').count() != 2 {
            return Err(CoreError::Component {
                component: self.name.clone(),
                message: format!("repository {:?} must be owner/name", self.repository),
            });
        }
        if !self.file.contains("{version}") {
            return Err(CoreError::Component {
                component: self.name.clone(),
                message: "file template must contain {version}".to_owned(),
            });
        }
        safe_join(Path::new("/"), &self.file.replace("{version}", "0.0.0"))?;
        for reference in &self.references {
            safe_join(Path::new("/"), reference)?;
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
                return Err(CoreError::Component {
                    component: self.name.clone(),
                    message: format!("validation task {task:?} is not a mise task name"),
                });
            }
        }
        if let Some(min_age) = &self.min_age {
            crate::version::parse_duration(min_age)?;
        }
        match &self.source {
            Source::ReleaseAsset { asset } => {
                if asset.is_empty() {
                    return Err(CoreError::Component {
                        component: self.name.clone(),
                        message: "release-asset source needs a non-empty asset".to_owned(),
                    });
                }
            }
            Source::GitFile { path } => {
                safe_join(Path::new("/"), path)?;
            }
        }
        Ok(())
    }

    /// Renders the repository-relative file path for `version`.
    pub fn file_for(&self, version: &str) -> Result<String> {
        Ok(self.file.replace("{version}", version))
    }

    /// Returns the effective cooldown in seconds.
    pub fn min_age_secs(&self, defaults: &Settings) -> Result<i64> {
        let value = self.min_age.as_deref().unwrap_or(&defaults.min_age);
        crate::version::parse_duration(value)
    }

    /// Renders the commit and pull request title for `version`.
    #[must_use]
    pub fn title_for(&self, version: &str) -> String {
        self.commit_template
            .replace("{name}", &self.name)
            .replace("{version}", version)
    }
}

fn default_tag_prefix() -> String {
    "v".to_owned()
}

fn default_commit_template() -> String {
    "{name}: Update to v{version}".to_owned()
}

/// How a version bump is classified as breaking.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Breaking {
    /// Only the major component is breaking; 0.x minors are allowed.
    #[default]
    Major,
    /// The first non-zero component is breaking, as in cargo's caret ranges.
    Caret,
}

#[cfg(test)]
mod tests {
    use super::*;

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
        parse(MINIMAL).validate().expect("component validates");
    }

    #[test]
    fn rejects_invalid_names() {
        let text = MINIMAL.replace("name = \"demo\"", "name = \"Demo_1\"");
        assert!(parse(&text).validate().is_err());
    }

    #[test]
    fn requires_a_version_placeholder() {
        let text = MINIMAL.replace("demo-v{version}.yaml", "demo.yaml");
        assert!(parse(&text).validate().is_err());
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
            component.file_for("1.2.3").expect("path"),
            "demo/manifests/demo-v1.2.3.yaml"
        );
    }
}
