//! In-place edits applied to hand-written files.

use std::path::Path;

use serde::Deserialize;

use super::CatalogError;
use crate::error::Result;
use crate::path::safe_join;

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
    pub(super) fn validate(&self) -> Result<()> {
        safe_join(Path::new("/"), &self.path)?;
        if !self.find.contains("{current_version}") {
            return Err(CatalogError::EditFindTemplate {
                template: self.find.clone(),
            }
            .into());
        }
        if !self.replace.contains("{version}") {
            return Err(CatalogError::EditReplaceTemplate {
                template: self.replace.clone(),
            }
            .into());
        }
        if self.count == 0 {
            return Err(CatalogError::EmptyEditCount.into());
        }
        Ok(())
    }
}

const fn default_count() -> usize {
    1
}
