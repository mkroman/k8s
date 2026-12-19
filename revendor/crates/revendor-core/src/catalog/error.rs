//! Errors raised while validating the catalog as a whole.

use thiserror::Error;

use crate::duration::DurationError;

/// Errors raised while validating the catalog as a whole.
#[derive(Debug, Error)]
#[must_use]
pub enum CatalogError {
    /// The catalog does not declare any components or declarations.
    #[error("invalid catalog: the catalog has no components or declarations")]
    Empty,
    /// Two components share the same name.
    #[error("invalid catalog: duplicate component {name}")]
    DuplicateComponent {
        /// The duplicated component name.
        name: String,
    },
    /// Two groups share the same name.
    #[error("invalid catalog: duplicate group {name}")]
    DuplicateGroup {
        /// The duplicated group name.
        name: String,
    },
    /// A group name is not a valid unit name.
    #[error("invalid catalog: group {name:?} must contain only ASCII letters, digits and hyphens")]
    InvalidGroupName {
        /// The offending group name.
        name: String,
    },
    /// A group has no members.
    #[error("invalid catalog: group {group} has no components or dependencies")]
    EmptyGroup {
        /// The group with no members.
        group: String,
    },
    /// A group refers to a component that is not in the catalog.
    #[error("invalid catalog: group {group} refers to unknown component {component}")]
    UnknownGroupMember {
        /// The group name.
        group: String,
        /// The unknown component.
        component: String,
    },
    /// A group lists a component or dependency more than once.
    #[error("invalid catalog: group {group} lists member {component} more than once")]
    DuplicateGroupMember {
        /// The group name.
        group: String,
        /// The duplicated component or dependency id.
        component: String,
    },
    /// A component belongs to more than one group.
    #[error("invalid catalog: component {component} belongs to both {first} and {second}")]
    OverlappingGroupMember {
        /// The component in both groups.
        component: String,
        /// The first group.
        first: String,
        /// The second group.
        second: String,
    },
    /// A group name collides with a component name.
    #[error("invalid catalog: group {name} has the same name as a component")]
    GroupComponentName {
        /// The shared name.
        name: String,
    },
    /// A group name collides with a dependency ID.
    #[error("invalid catalog: group {name} has the same name as a dependency")]
    GroupDependencyName {
        /// The shared group and dependency name.
        name: String,
    },
    /// A group refers to a dependency that is not declared in the catalog.
    #[error("invalid catalog: group {group} refers to unknown dependency {dependency}")]
    UnknownGroupDependency {
        /// The group name.
        group: String,
        /// The unknown dependency ID.
        dependency: String,
    },
    /// A dependency belongs to more than one group.
    #[error("invalid catalog: dependency {dependency} belongs to both {first} and {second}")]
    OverlappingGroupDependency {
        /// The dependency in both groups.
        dependency: String,
        /// The first group.
        first: String,
        /// The second group.
        second: String,
    },
    /// Two live declarations explicitly name the same dependency.
    #[error("invalid catalog: duplicate dependency {name}")]
    DuplicateDependency {
        /// The duplicated dependency ID.
        name: String,
    },
    /// A dependency ID collides with a component name.
    #[error("invalid catalog: dependency {name} has the same name as a component")]
    DependencyComponentName {
        /// The shared dependency and component name.
        name: String,
    },
    /// Two declarations target the same file and mapping path.
    #[error("invalid catalog: duplicate declaration at {file} path {path:?}")]
    DuplicateDeclaration {
        /// Repository-relative file of the duplicate declaration.
        file: String,
        /// YAML mapping path of the duplicate declaration.
        path: Vec<String>,
    },
    /// A declaration file is not a normalized repository-relative path.
    #[error(
        "invalid catalog: declaration file {file:?} must be a normalized repository-relative path"
    )]
    InvalidDeclarationFile {
        /// The offending file path.
        file: String,
    },
    /// A declaration path is empty or contains an empty segment.
    #[error(
        "invalid catalog: declaration for {file} needs a non-empty YAML path with non-empty segments"
    )]
    InvalidDeclarationPath {
        /// The declaration file whose path is invalid.
        file: String,
    },
    /// An explicit declaration dependency ID is not a valid name.
    #[error(
        "invalid catalog: dependency name {name:?} must contain only ASCII letters, digits and hyphens"
    )]
    InvalidDeclarationDependency {
        /// The offending dependency name.
        name: String,
    },
    /// A dependency repository is not in `owner/name` form.
    #[error("invalid catalog: dependency repository {repository:?} must be owner/name")]
    InvalidDependencyRepository {
        /// The offending repository locator.
        repository: String,
    },
    /// A dependency tag template does not have exactly one `{version}`.
    #[error(
        "invalid catalog: dependency tag template {tag:?} must contain exactly one {{version}} placeholder and no other braces"
    )]
    InvalidDependencyTagTemplate {
        /// The offending tag template.
        tag: String,
    },
    /// A `requires_images` entry is not a valid image repository.
    #[error(
        "invalid catalog: requires_images entry {image:?} must be a non-empty image repository"
    )]
    InvalidImageRepository {
        /// The offending image repository.
        image: String,
    },
    /// A proof path is empty or has surrounding whitespace.
    #[error("invalid catalog: proof path {path:?} must be a non-empty relative path")]
    EmptyProofPath {
        /// The offending proof path.
        path: String,
    },
    /// A Helm release name is not a valid release identifier.
    #[error(
        "invalid catalog: Helm release {release:?} must be a valid Helm release name (lowercase letters, digits, and hyphens, at most 53 characters)"
    )]
    InvalidProofRelease {
        /// The offending Helm release name.
        release: String,
    },
    /// A manager enable pattern or `exclude_paths` glob is malformed.
    #[error(
        "invalid catalog: manager enable pattern or exclude_paths pattern {manager:?} is invalid"
    )]
    InvalidManager {
        /// The offending manager or path pattern.
        manager: String,
    },
    /// Two patterns in the same manager list are identical.
    #[error("invalid catalog: duplicate manager or exclude_paths pattern {manager:?}")]
    DuplicateManager {
        /// The duplicated manager or path pattern.
        manager: String,
    },
    /// The dependency lock directory is not a normalized repository-relative path.
    #[error(
        "invalid catalog: dependency_lock_dir {dir:?} must be a normalized repository-relative path"
    )]
    InvalidDependencyLockDir {
        /// The offending directory path.
        dir: String,
    },
    /// The publish repository is not in `owner/name` form.
    #[error("invalid catalog: publish_repository {repository:?} must be owner/name")]
    PublishRepository {
        /// The offending repository name.
        repository: String,
    },
    /// A duration setting could not be parsed.
    #[error("invalid catalog: {duration}")]
    Duration {
        /// The duration parser error.
        duration: DurationError,
    },
    /// An edit find template lacks the `{current_version}` placeholder.
    #[error("invalid catalog: edit find template {template:?} must contain {{current_version}}")]
    EditFindTemplate {
        /// The offending find template.
        template: String,
    },
    /// An edit replace template lacks the `{version}` placeholder.
    #[error("invalid catalog: edit replace template {template:?} must contain {{version}}")]
    EditReplaceTemplate {
        /// The offending replace template.
        template: String,
    },
    /// An edit expects zero occurrences.
    #[error("invalid catalog: edit count must be greater than zero")]
    EmptyEditCount,
}

impl From<DurationError> for CatalogError {
    fn from(duration: DurationError) -> Self {
        Self::Duration { duration }
    }
}
