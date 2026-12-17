//! Expansion of owned globs against the worktree.

use std::io::ErrorKind;
use std::path::Path;

use crate::error::{CoreError, Result};
use crate::path;

/// Lists the repository-relative files matching an owned glob pattern.
///
/// A pattern without a directory separator or a missing directory matches
/// nothing.
pub(super) fn list_pattern(root: &Path, pattern: &str) -> Result<Vec<String>> {
    let Some((directory, file_pattern)) = pattern.rsplit_once('/') else {
        return Ok(Vec::new());
    };
    let path = path::safe_join(root, directory)?;
    let entries = match std::fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(CoreError::Read { path, source });
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| CoreError::Read {
            path: path.clone(),
            source,
        })?;
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if path::glob_match(file_pattern, &name) {
            files.push(format!("{directory}/{name}"));
        }
    }
    files.sort();
    Ok(files)
}
