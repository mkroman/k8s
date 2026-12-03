//! The `catalog.toml` model.

use std::path::Path;

use serde::Deserialize;

use crate::error::{CoreError, Result};
use crate::util::safe_join;

/// Repository-wide settings for the catalog.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    /// Defaults shared by every component.
    #[serde(default)]
    pub settings: Settings,
    /// Components whose files are vendored into this repository.
    pub components: Vec<Component>,
}

impl Catalog {
    /// Loads and validates a catalog from `root`.
    pub fn load(root: &Path, relative: &str) -> Result<Self> {
        let path = safe_join(root, relative)?;
        let text = std::fs::read_to_string(&path).map_err(|source| CoreError::Read {
            path: path.clone(),
            source,
        })?;
        let catalog: Self = toml::from_str(&text).map_err(|source| CoreError::TomlRead {
            path: path.clone(),
            source,
        })?;
        catalog.validate()?;
        Ok(catalog)
    }

    /// Checks catalog-wide invariants.
    fn validate(&self) -> Result<()> {
        if self.components.is_empty() {
            return Err(CoreError::Catalog {
                message: "the catalog has no components".to_owned(),
            });
        }
        let mut names = std::collections::BTreeSet::new();
        for component in &self.components {
            if !names.insert(component.name.as_str()) {
                return Err(CoreError::Catalog {
                    message: format!("duplicate component {}", component.name),
                });
            }
            component.validate()?;
        }
        crate::version::parse_duration(&self.settings.ready_after)?;
        if let Some(repository) = &self.settings.publish_repository
            && repository.split('/').count() != 2
        {
            return Err(CoreError::Catalog {
                message: format!("publish_repository {repository:?} must be owner/name"),
            });
        }
        Ok(())
    }

    /// Looks up a component by name.
    #[must_use]
    pub fn component(&self, name: &str) -> Option<&Component> {
        self.components.iter().find(|item| item.name == name)
    }
}

/// Catalog defaults.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Minimum age before an update is proposed. `0s` disables the cooldown.
    #[serde(default = "default_min_age")]
    pub min_age: String,
    /// Minimum age of a release asset before it is considered complete.
    #[serde(default = "default_ready_after")]
    pub ready_after: String,
    /// Branch the updater branches from.
    #[serde(default = "default_branch")]
    pub default_branch: String,
    /// Directory holding one lock file per component, relative to the repo root.
    #[serde(default = "default_lock_dir")]
    pub lock_dir: String,
    /// Maximum number of release pages to read when looking for the latest tag.
    #[serde(default = "default_release_pages")]
    pub release_pages: usize,
    /// Repository that receives update branches and pull requests.
    pub publish_repository: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            min_age: default_min_age(),
            ready_after: default_ready_after(),
            default_branch: default_branch(),
            lock_dir: default_lock_dir(),
            release_pages: default_release_pages(),
            publish_repository: None,
        }
    }
}

fn default_min_age() -> String {
    "0s".to_owned()
}

fn default_ready_after() -> String {
    "10m".to_owned()
}

fn default_branch() -> String {
    "main".to_owned()
}

fn default_lock_dir() -> String {
    "revendor/locks".to_owned()
}

fn default_release_pages() -> usize {
    10
}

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
    fn validate(&self) -> Result<()> {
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

fn default_count() -> usize {
    1
}

/// An in-place edit to a hand-written file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    /// Repository-relative file to edit.
    pub path: String,
    /// Template containing `{current_version}`.
    pub find: String,
    /// Template containing `{version}`.
    pub replace: String,
    /// Exact number of occurrences expected.
    #[serde(default = "default_count")]
    pub count: usize,
}

impl Edit {
    fn validate(&self) -> Result<()> {
        safe_join(Path::new("/"), &self.path)?;
        if !self.find.contains("{current_version}") {
            return Err(CoreError::Catalog {
                message: format!(
                    "edit find template {:?} must contain {{current_version}}",
                    self.find
                ),
            });
        }
        if !self.replace.contains("{version}") {
            return Err(CoreError::Catalog {
                message: format!(
                    "edit replace template {:?} must contain {{version}}",
                    self.replace
                ),
            });
        }
        if self.count == 0 {
            return Err(CoreError::Catalog {
                message: "edit count must be greater than zero".to_owned(),
            });
        }
        Ok(())
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
[[components]]
name = "demo"
repository = "example/demo"
file = "demo/manifests/demo-v{version}.yaml"
source = { kind = "release-asset", asset = "demo.yaml" }
"#;

    #[test]
    fn loads_a_minimal_catalog() {
        let catalog: Catalog = toml::from_str(MINIMAL).expect("catalog parses");
        catalog.validate().expect("catalog validates");
        assert_eq!(catalog.components[0].name, "demo");
        assert_eq!(
            catalog.components[0].file_for("1.2.3").expect("path"),
            "demo/manifests/demo-v1.2.3.yaml"
        );
        assert_eq!(
            catalog.components[0].title_for("1.2.3"),
            "demo: Update to v1.2.3"
        );
    }

    #[test]
    fn rejects_unknown_keys() {
        let text = format!("{MINIMAL}\nextra = true\n");
        let result: std::result::Result<Catalog, _> = toml::from_str(&text);
        assert!(result.is_err());
    }

    #[test]
    fn rejects_unsafe_paths() {
        let text = MINIMAL.replace(
            "demo/manifests/demo-v{version}.yaml",
            "../escape-{version}.yaml",
        );
        let catalog: Catalog = toml::from_str(&text).expect("catalog parses");
        assert!(catalog.validate().is_err());
    }
}
