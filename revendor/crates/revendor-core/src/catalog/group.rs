//! Configured update groups.

use serde::{Deserialize, Serialize};

/// A configured set of components or live dependencies whose updates share a
/// pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// Stable group name, used as the pull request unit name.
    pub name: String,
    /// Human-readable description shown in reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Component names that belong to this group.
    #[serde(default)]
    pub components: Vec<String>,
    /// Dependency IDs that belong to this group.
    #[serde(default)]
    pub dependencies: Vec<String>,
}

impl Group {
    /// Returns whether `name` is a syntactically valid group name.
    #[must_use]
    pub fn valid_name(name: &str) -> bool {
        super::valid_dependency_name(name)
    }
}
