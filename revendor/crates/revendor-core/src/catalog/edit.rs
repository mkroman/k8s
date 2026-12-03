//! In-place edits applied to hand-written files.

use std::path::Path;

use serde::Deserialize;

use crate::error::{CoreError, Result};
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

fn default_count() -> usize {
    1
}
