//! Errors raised while validating the catalog as a whole.

use thiserror::Error;

use crate::duration::DurationError;

/// Errors raised while validating the catalog as a whole.
#[derive(Debug, Error)]
#[must_use]
pub enum CatalogError {
    /// The catalog does not declare any components.
    #[error("invalid catalog: the catalog has no components")]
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
    #[error("invalid catalog: group {group} has no components")]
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
    /// A group lists a component more than once.
    #[error("invalid catalog: group {group} lists component {component} more than once")]
    DuplicateGroupMember {
        /// The group name.
        group: String,
        /// The duplicated component.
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
