//! Filesystem helpers for copying and reading a Helm chart tree.

use std::fs::DirEntry;
use std::path::Path;

use crate::error::RenderError;

/// Copies `source` into `destination`, preserving sorted directory traversal.
pub(super) fn copy_directory(source: &Path, destination: &Path) -> Result<(), RenderError> {
    std::fs::create_dir_all(destination).map_err(|error| RenderError::io(destination, error))?;
    let mut entries = std::fs::read_dir(source)
        .map_err(|error| RenderError::io(source, error))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| RenderError::io(source, error))?;
    entries.sort_by_key(DirEntry::file_name);

    for entry in entries {
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        let file_type = entry
            .file_type()
            .map_err(|error| RenderError::io(&source_path, error))?;
        if file_type.is_dir() {
            copy_directory(&source_path, &destination_path)?;
        } else {
            // `fs::copy` follows symlinks. Chart templates use regular files
            // in practice; a symlinked directory fails with a clear I/O error.
            std::fs::copy(&source_path, &destination_path)
                .map_err(|error| RenderError::io(&source_path, error))?;
        }
    }
    Ok(())
}

/// Reads every regular file below `root` into a sorted list of relative paths
/// and contents.
pub(super) fn read_tree(root: &Path) -> Result<Vec<(String, Vec<u8>)>, RenderError> {
    fn walk(
        root: &Path,
        directory: &Path,
        files: &mut Vec<(String, Vec<u8>)>,
    ) -> Result<(), RenderError> {
        let mut entries = std::fs::read_dir(directory)
            .map_err(|error| RenderError::io(directory, error))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| RenderError::io(directory, error))?;
        entries.sort_by_key(DirEntry::file_name);

        for entry in entries {
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|error| RenderError::io(&path, error))?;
            if file_type.is_dir() {
                walk(root, &path, files)?;
            } else if file_type.is_file() {
                let relative = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                let contents =
                    std::fs::read(&path).map_err(|error| RenderError::io(&path, error))?;
                files.push((relative, contents));
            }
        }
        Ok(())
    }

    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    Ok(files)
}
