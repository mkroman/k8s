//! The catalog itself: repository-wide settings and the component list.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;

use super::CatalogError;
use crate::catalog::{Component, Declaration, Group, Managers, Settings};
use crate::duration;
use crate::error::{CoreError, Result};
use crate::path;

/// Repository-wide settings for the catalog.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    /// Defaults shared by every component and live dependency.
    #[serde(default)]
    pub settings: Settings,
    /// Components whose files are vendored into this repository.
    #[serde(default)]
    pub components: Vec<Component>,
    /// Configured groups whose updates share a pull request.
    #[serde(default)]
    pub groups: Vec<Group>,
    /// Live dependency manager selection.
    #[serde(default)]
    pub managers: Managers,
    /// Live dependency occurrences found in hand-written files.
    #[serde(default)]
    pub declarations: Vec<Declaration>,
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
    ///
    /// # Errors
    ///
    /// Returns [`CoreError`] when the catalog is empty, a manager pattern or
    /// setting is invalid, or a component, declaration, or group is invalid.
    pub fn validate(&self) -> Result<()> {
        if self.components.is_empty() && self.declarations.is_empty() {
            return Err(CatalogError::Empty.into());
        }
        self.managers.validate()?;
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
        let dependency_names = self.validate_declarations(&names)?;
        self.validate_groups(&names, &dependency_names)?;
        duration::parse_duration(&self.settings.ready_after)?;
        duration::parse_duration(&self.settings.dependencies.min_age)?;
        duration::parse_duration(&self.settings.dependencies.ready_after)?;
        if path::relative_path_problem(&self.settings.dependency_lock_dir).is_some() {
            return Err(CatalogError::InvalidDependencyLockDir {
                dir: self.settings.dependency_lock_dir.clone(),
            }
            .into());
        }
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

    fn validate_declarations<'a>(
        &'a self,
        component_names: &BTreeSet<&str>,
    ) -> Result<BTreeSet<&'a str>> {
        let mut dependency_names = BTreeSet::new();
        let mut locations: BTreeSet<(&str, &[String])> = BTreeSet::new();
        for declaration in &self.declarations {
            declaration.validate()?;
            if !locations.insert((declaration.file.as_str(), declaration.path.as_slice())) {
                return Err(CatalogError::DuplicateDeclaration {
                    file: declaration.file.clone(),
                    path: declaration.path.clone(),
                }
                .into());
            }
            if let Some(dependency) = declaration.dependency_id() {
                if component_names.contains(dependency) {
                    return Err(CatalogError::DependencyComponentName {
                        name: dependency.to_owned(),
                    }
                    .into());
                }
                if !dependency_names.insert(dependency) {
                    return Err(CatalogError::DuplicateDependency {
                        name: dependency.to_owned(),
                    }
                    .into());
                }
            }
        }
        Ok(dependency_names)
    }

    fn validate_groups(
        &self,
        component_names: &BTreeSet<&str>,
        dependency_names: &BTreeSet<&str>,
    ) -> Result<()> {
        let mut group_names = BTreeSet::new();
        let mut membership: BTreeMap<&str, &str> = BTreeMap::new();
        for group in &self.groups {
            if !Group::valid_name(&group.name) {
                return Err(CatalogError::InvalidGroupName {
                    name: group.name.clone(),
                }
                .into());
            }
            if component_names.contains(group.name.as_str()) {
                return Err(CatalogError::GroupComponentName {
                    name: group.name.clone(),
                }
                .into());
            }
            if dependency_names.contains(group.name.as_str()) {
                return Err(CatalogError::GroupDependencyName {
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
            if group.components.is_empty() && group.dependencies.is_empty() {
                return Err(CatalogError::EmptyGroup {
                    group: group.name.clone(),
                }
                .into());
            }
            let mut members = BTreeSet::new();
            for member in group.components.iter().chain(&group.dependencies) {
                if !members.insert(member.as_str()) {
                    return Err(CatalogError::DuplicateGroupMember {
                        group: group.name.clone(),
                        component: member.clone(),
                    }
                    .into());
                }
            }
            for component in &group.components {
                if !component_names.contains(component.as_str()) {
                    return Err(CatalogError::UnknownGroupMember {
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
            for dependency in &group.dependencies {
                if !dependency_names.contains(dependency.as_str()) {
                    return Err(CatalogError::UnknownGroupDependency {
                        group: group.name.clone(),
                        dependency: dependency.clone(),
                    }
                    .into());
                }
                if let Some(first) = membership.insert(dependency.as_str(), group.name.as_str()) {
                    return Err(CatalogError::OverlappingGroupDependency {
                        dependency: dependency.clone(),
                        first: first.to_owned(),
                        second: group.name.clone(),
                    }
                    .into());
                }
            }
        }
        Ok(())
    }

    /// Looks up a component by name.
    #[must_use]
    pub fn component(&self, name: &str) -> Option<&Component> {
        self.components.iter().find(|item| item.name == name)
    }

    /// Looks up a live dependency declaration by explicit dependency ID.
    #[must_use]
    pub fn declaration(&self, dependency: &str) -> Option<&Declaration> {
        self.declarations
            .iter()
            .find(|item| item.dependency_id() == Some(dependency))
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

    /// Returns the group containing `dependency`, when it belongs to one.
    #[must_use]
    pub fn group_for_dependency(&self, dependency: &str) -> Option<&Group> {
        self.groups
            .iter()
            .find(|group| group.dependencies.iter().any(|name| name == dependency))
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

    const DECLARATION: &str = r#"
[[declarations]]
file = "apps/demo/values.yaml"
path = ["image", "tag"]
source = { kind = "github.release", repository = "owner/demo", tag = "v{version}" }
dependency = "demo-dep"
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

        let group = format!(
            "{MINIMAL}\n[[groups]]\nname = \"demo\"\ncomponents = [\"demo\"]\nextra = true\n"
        );
        assert!(
            toml::from_str::<Catalog>(&group).is_err(),
            "unknown group keys must be rejected"
        );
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
    fn rejects_an_empty_catalog() {
        let catalog: Catalog = toml::from_str("").expect("empty TOML parses");
        assert!(catalog.validate().is_err());
    }

    #[test]
    fn allows_declarations_without_components() {
        let catalog: Catalog = toml::from_str(DECLARATION).expect("catalog parses");
        catalog
            .validate()
            .expect("declaration-only catalog validates");
        assert!(catalog.components.is_empty());
        assert_eq!(
            catalog
                .declaration("demo-dep")
                .map(|declaration| declaration.file.as_str()),
            Some("apps/demo/values.yaml")
        );
    }

    #[test]
    fn validates_manager_selection_and_dependency_settings() {
        let text = format!(
            r#"[settings]
dependency_lock_dir = "revendor/locks/dependencies"

[settings.dependencies]
max_bump = "patch"
min_age = "1h"
ready_after = "5m"

[managers]
enable = ["helm-*"]
exclude_paths = ["renovate/**", "**/testdata/**"]

{MINIMAL}{DECLARATION}"#
        );
        let catalog: Catalog = toml::from_str(&text).expect("catalog parses");
        catalog.validate().expect("catalog validates");
        assert!(catalog.managers.is_enabled("helm-values"));
        assert!(catalog.managers.is_enabled("helm-values.chart.app-version"));
        assert!(!catalog.managers.is_enabled("helm.chart.app-version"));
        assert!(!catalog.managers.is_enabled("workflow-env"));
        assert!(!catalog.managers.is_enabled("workflow.image-env.inline"));
        assert!(catalog.managers.is_path_excluded("renovate/deps.toml"));
        assert!(
            catalog
                .managers
                .is_path_excluded("apps/testdata/values.yaml")
        );
        assert!(!catalog.managers.is_path_excluded("apps/demo/values.yaml"));
        assert_eq!(
            catalog.settings.dependencies.max_bump,
            crate::catalog::DependencyBump::Patch
        );

        let bad_manager = text.replace("helm-*", "helm values");
        let catalog: Catalog = toml::from_str(&bad_manager).expect("catalog parses");
        assert!(catalog.validate().is_err());

        let bad_exclude = text.replace("renovate/**", "renovate [x]");
        let catalog: Catalog = toml::from_str(&bad_exclude).expect("catalog parses");
        assert!(catalog.validate().is_err());

        let bad_duration = text.replace("min_age = \"1h\"", "min_age = \"forever\"");
        let catalog: Catalog = toml::from_str(&bad_duration).expect("catalog parses");
        assert!(catalog.validate().is_err());
    }

    #[test]
    fn rejects_invalid_dependency_lock_dir() {
        use crate::catalog::CatalogError;
        use crate::error::CoreError;

        let valid: Catalog = toml::from_str(MINIMAL).expect("catalog parses");
        valid.validate().expect("default lock dir validates");

        for dir in [
            "",
            " ",
            "revendor/locks dependencies",
            "revendor/locks\n",
            "revendor/locks/",
            "/revendor/locks",
            "revendor//locks",
            ".",
            "./revendor/locks",
            "revendor/./locks",
            "revendor/../locks",
            "../locks",
            "revendor\\locks",
        ] {
            let mut catalog: Catalog = toml::from_str(MINIMAL).expect("catalog parses");
            catalog.settings.dependency_lock_dir = dir.to_owned();
            assert!(
                matches!(
                    catalog.validate(),
                    Err(CoreError::Catalog(
                        CatalogError::InvalidDependencyLockDir { .. }
                    ))
                ),
                "dependency_lock_dir {dir:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_duplicate_declarations_and_dependency_collisions() {
        let duplicate = format!("{DECLARATION}{DECLARATION}");
        let catalog: Catalog = toml::from_str(&duplicate).expect("catalog parses");
        assert!(catalog.validate().is_err());

        let duplicate_with_dot = format!(
            "{DECLARATION}{}",
            DECLARATION.replace("apps/demo/values.yaml", "./apps/demo/values.yaml")
        );
        let catalog: Catalog = toml::from_str(&duplicate_with_dot).expect("catalog parses");
        assert!(
            matches!(
                catalog.validate(),
                Err(crate::error::CoreError::Catalog(
                    crate::catalog::CatalogError::InvalidDeclarationFile { .. }
                ))
            ),
            "non-normalized duplicate declaration path must be rejected"
        );

        let duplicate_dependency = format!(
            r#"{DECLARATION}
[[declarations]]
file = "apps/other/values.yaml"
path = ["image", "tag"]
source = {{ kind = "github.tags", repository = "owner/demo", tag = "{{version}}" }}
dependency = "demo-dep"
"#
        );
        let catalog: Catalog = toml::from_str(&duplicate_dependency).expect("catalog parses");
        assert!(catalog.validate().is_err());

        let colliding_declaration = format!(
            r#"{MINIMAL}
[[declarations]]
file = "apps/other/values.yaml"
path = ["image", "tag"]
source = {{ kind = "github.release", repository = "owner/demo", tag = "v{{version}}" }}
dependency = "demo"
"#
        );
        let catalog: Catalog = toml::from_str(&colliding_declaration).expect("catalog parses");
        assert!(catalog.validate().is_err());
    }

    #[test]
    fn validates_dependency_only_and_mixed_groups() {
        let text = format!(
            r#"{MINIMAL}{DECLARATION}
[[declarations]]
file = "apps/other/values.yaml"
path = ["image", "tag"]
source = {{ kind = "github.tags", repository = "owner/other", tag = "{{version}}" }}
dependency = "other-dep"

[[groups]]
name = "live-only"
dependencies = ["demo-dep"]

[[groups]]
name = "mixed"
components = ["demo"]
dependencies = ["other-dep"]
"#
        );
        let catalog: Catalog = toml::from_str(&text).expect("catalog parses");
        catalog.validate().expect("catalog validates");
        assert_eq!(
            catalog
                .group_for_dependency("demo-dep")
                .map(|group| group.name.as_str()),
            Some("live-only")
        );
        assert_eq!(
            catalog
                .group_for_component("demo")
                .map(|group| group.name.as_str()),
            Some("mixed")
        );

        let dependency_only = format!(
            r#"{DECLARATION}
[[groups]]
name = "live"
dependencies = ["demo-dep"]
"#
        );
        let catalog: Catalog = toml::from_str(&dependency_only).expect("catalog parses");
        catalog.validate().expect("dependency-only group validates");
    }

    #[test]
    fn rejects_invalid_dependency_groups() {
        let unknown = format!(
            r#"{DECLARATION}
[[groups]]
name = "live"
dependencies = ["missing"]
"#
        );
        let catalog: Catalog = toml::from_str(&unknown).expect("catalog parses");
        assert!(catalog.validate().is_err());

        let overlap = format!(
            r#"{DECLARATION}
[[groups]]
name = "first"
dependencies = ["demo-dep"]

[[groups]]
name = "second"
dependencies = ["demo-dep"]
"#
        );
        let catalog: Catalog = toml::from_str(&overlap).expect("catalog parses");
        assert!(catalog.validate().is_err());

        let duplicate_across_lists = format!(
            r#"{MINIMAL}
[[groups]]
name = "mixed"
components = ["demo"]
dependencies = ["demo"]
"#
        );
        let catalog: Catalog = toml::from_str(&duplicate_across_lists).expect("catalog parses");
        assert!(catalog.validate().is_err());

        let name_collision = format!(
            r#"{DECLARATION}
[[groups]]
name = "demo-dep"
dependencies = ["demo-dep"]
"#
        );
        let catalog: Catalog = toml::from_str(&name_collision).expect("catalog parses");
        assert!(catalog.validate().is_err());

        let empty_group = format!(
            r#"{DECLARATION}
[[groups]]
name = "empty"
"#
        );
        let catalog: Catalog = toml::from_str(&empty_group).expect("catalog parses");
        assert!(catalog.validate().is_err());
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
