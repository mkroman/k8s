//! The catalog itself: repository-wide settings and the component list.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;

use super::CatalogError;
use crate::catalog::{Component, Group, Settings};
use crate::duration;
use crate::error::{CoreError, Result};
use crate::path;

/// Repository-wide settings for the catalog.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    /// Defaults shared by every component.
    #[serde(default)]
    pub settings: Settings,
    /// Components whose files are vendored into this repository.
    pub components: Vec<Component>,
    /// Configured groups whose updates share a pull request.
    #[serde(default)]
    pub groups: Vec<Group>,
}

impl Catalog {
    /// Loads and validates a catalog from `root`.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError`] when `relative` escapes `root`, the file cannot be
    /// read, the contents are not valid TOML, or the catalog fails validation.
    pub fn load(root: &Path, relative: &str) -> Result<Self> {
        let path = path::safe_join(root, relative)?;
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
            return Err(CatalogError::Empty.into());
        }
        let mut names = BTreeSet::new();
        for component in &self.components {
            if !names.insert(component.name.as_str()) {
                return Err(CatalogError::DuplicateComponent {
                    name: component.name.clone(),
                }
                .into());
            }
            component.validate()?;
        }
        let mut group_names = BTreeSet::new();
        let mut membership: BTreeMap<&str, &str> = BTreeMap::new();
        for group in &self.groups {
            if !Group::valid_name(&group.name) {
                return Err(CatalogError::InvalidGroupName {
                    name: group.name.clone(),
                }
                .into());
            }
            if names.contains(group.name.as_str()) {
                return Err(CatalogError::GroupComponentName {
                    name: group.name.clone(),
                }
                .into());
            }
            if !group_names.insert(group.name.as_str()) {
                return Err(CatalogError::DuplicateGroup {
                    name: group.name.clone(),
                }
                .into());
            }
            if group.components.is_empty() {
                return Err(CatalogError::EmptyGroup {
                    group: group.name.clone(),
                }
                .into());
            }
            let mut members = BTreeSet::new();
            for component in &group.components {
                if !names.contains(component.as_str()) {
                    return Err(CatalogError::UnknownGroupMember {
                        group: group.name.clone(),
                        component: component.clone(),
                    }
                    .into());
                }
                if !members.insert(component.as_str()) {
                    return Err(CatalogError::DuplicateGroupMember {
                        group: group.name.clone(),
                        component: component.clone(),
                    }
                    .into());
                }
                if let Some(first) = membership.insert(component.as_str(), group.name.as_str()) {
                    return Err(CatalogError::OverlappingGroupMember {
                        component: component.clone(),
                        first: first.to_owned(),
                        second: group.name.clone(),
                    }
                    .into());
                }
            }
        }
        duration::parse_duration(&self.settings.ready_after)?;
        if let Some(repository) = &self.settings.publish_repository
            && repository.split('/').count() != 2
        {
            return Err(CatalogError::PublishRepository {
                repository: repository.clone(),
            }
            .into());
        }
        Ok(())
    }

    /// Looks up a component by name.
    #[must_use]
    pub fn component(&self, name: &str) -> Option<&Component> {
        self.components.iter().find(|item| item.name == name)
    }

    /// Looks up a group by name.
    #[must_use]
    pub fn group(&self, name: &str) -> Option<&Group> {
        self.groups.iter().find(|item| item.name == name)
    }

    /// Returns the group containing `component`, when it belongs to one.
    #[must_use]
    pub fn group_for_component(&self, component: &str) -> Option<&Group> {
        self.groups
            .iter()
            .find(|group| group.components.iter().any(|name| name == component))
    }
}

#[cfg(test)]
mod tests {
    use crate::catalog::Catalog;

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
            catalog.components[0].file_for("1.2.3"),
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
        let result: Result<Catalog, _> = toml::from_str(&text);
        assert!(result.is_err(), "unknown catalog keys must be rejected");
    }

    #[test]
    fn rejects_unsafe_paths() {
        let text = MINIMAL.replace(
            "demo/manifests/demo-v{version}.yaml",
            "../escape-{version}.yaml",
        );
        let catalog: Catalog = toml::from_str(&text).expect("catalog parses");
        assert!(
            catalog.validate().is_err(),
            "a file template escaping the repository must be rejected"
        );
    }
    #[test]
    fn validates_group_membership() {
        use crate::catalog::CatalogError;
        use crate::error::CoreError;

        let second = r#"
[[components]]
name = "other"
repository = "example/other"
file = "other/manifests/other-v{version}.yaml"
source = { kind = "release-asset", asset = "other.yaml" }
"#;
        let valid = format!(
            "{MINIMAL}{second}\n[[groups]]\nname = \"demo-group\"\ncomponents = [\"demo\", \"other\"]\n"
        );
        let catalog: Catalog = toml::from_str(&valid).expect("catalog parses");
        catalog.validate().expect("catalog validates");
        assert_eq!(
            catalog
                .group_for_component("demo")
                .map(|group| group.name.as_str()),
            Some("demo-group")
        );
        let unknown = valid.replace("\"other\"]", "\"missing\"]");
        let catalog: Catalog = toml::from_str(&unknown).expect("catalog parses");
        assert!(
            matches!(
                catalog.validate(),
                Err(CoreError::Catalog(CatalogError::UnknownGroupMember { .. }))
            ),
            "an unknown group member must be rejected"
        );
        let overlap = format!("{valid}\n[[groups]]\nname = \"another\"\ncomponents = [\"demo\"]\n");
        let catalog: Catalog = toml::from_str(&overlap).expect("catalog parses");
        assert!(
            matches!(
                catalog.validate(),
                Err(CoreError::Catalog(
                    CatalogError::OverlappingGroupMember { .. }
                ))
            ),
            "overlapping group membership must be rejected"
        );
        let same_name =
            format!("{MINIMAL}{second}\n[[groups]]\nname = \"demo\"\ncomponents = [\"other\"]\n");
        let catalog: Catalog = toml::from_str(&same_name).expect("catalog parses");
        assert!(
            matches!(
                catalog.validate(),
                Err(CoreError::Catalog(CatalogError::GroupComponentName { .. }))
            ),
            "a group named like a component must be rejected"
        );
    }
}
