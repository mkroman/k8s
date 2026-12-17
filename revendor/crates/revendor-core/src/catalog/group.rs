//! Configured update groups.

use serde::Deserialize;

/// A configured set of components whose updates share a pull request.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// Stable group name, used as the pull request unit name.
    pub name: String,
    /// Human-readable description shown in reports.
    pub description: Option<String>,
    /// Component names that belong to this group.
    pub components: Vec<String>,
}

impl Group {
    /// Returns whether `name` is a syntactically valid group name.
    #[must_use]
    pub fn valid_name(name: &str) -> bool {
        !name.is_empty()
            && name
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '-')
    }
}
