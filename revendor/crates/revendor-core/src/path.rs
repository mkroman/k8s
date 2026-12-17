//! Repository-relative paths: containment, I/O, and matching.

use std::fs;
use std::io::ErrorKind;
use std::path::{Component as PathComponent, Path, PathBuf};

use regex::Regex;

use crate::error::{CoreError, Result};

/// Joins a repository-relative path to `root`, rejecting escapes.
///
/// # Errors
///
/// Returns [`CoreError::UnsafePath`] when `relative` is absolute or contains a
/// parent-directory component.
pub fn safe_join(root: &Path, relative: &str) -> Result<PathBuf> {
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err(CoreError::UnsafePath {
            path: relative.to_owned(),
        });
    }
    let mut joined = root.to_path_buf();
    for component in path.components() {
        match component {
            PathComponent::Normal(part) => joined.push(part),
            PathComponent::CurDir => {}
            PathComponent::ParentDir | PathComponent::RootDir | PathComponent::Prefix(_) => {
                return Err(CoreError::UnsafePath {
                    path: relative.to_owned(),
                });
            }
        }
    }
    Ok(joined)
}

/// Reads a repository-relative file as bytes.
///
/// # Errors
///
/// Returns [`CoreError::UnsafePath`] for an escaping path and
/// [`CoreError::Read`] when the file cannot be read.
pub fn read_bytes(root: &Path, relative: &str) -> Result<Vec<u8>> {
    let path = safe_join(root, relative)?;
    fs::read(&path).map_err(|source| CoreError::Read { path, source })
}

/// Reads a repository-relative file as UTF-8.
///
/// # Errors
///
/// Returns [`CoreError::UnsafePath`] for an escaping path and
/// [`CoreError::Read`] when the file cannot be read as UTF-8.
pub fn read_text(root: &Path, relative: &str) -> Result<String> {
    let path = safe_join(root, relative)?;
    fs::read_to_string(&path).map_err(|source| CoreError::Read { path, source })
}

/// Writes a repository-relative file, creating parent directories.
///
/// The write goes through a temporary file in the same directory so a crash
/// never leaves a partially written manifest behind.
///
/// # Errors
///
/// Returns [`CoreError::UnsafePath`] for an escaping path and
/// [`CoreError::Write`] when the file or its directory cannot be written.
pub fn write_file(root: &Path, relative: &str, bytes: &[u8]) -> Result<()> {
    let path = safe_join(root, relative)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| CoreError::Write {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let temp = path.with_extension("revendor-tmp");
    fs::write(&temp, bytes).map_err(|source| CoreError::Write {
        path: temp.clone(),
        source,
    })?;
    fs::rename(&temp, &path).map_err(|source| CoreError::Write {
        path: path.clone(),
        source,
    })?;
    Ok(())
}

/// Deletes a repository-relative file.
///
/// A file that is already absent is not an error.
///
/// # Errors
///
/// Returns [`CoreError::UnsafePath`] for an escaping path and
/// [`CoreError::Delete`] when the file exists but cannot be removed.
pub fn delete_file(root: &Path, relative: &str) -> Result<()> {
    let path = safe_join(root, relative)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(source) => Err(CoreError::Delete { path, source }),
    }
}

/// Returns the final path segment of a repository-relative path.
#[must_use]
pub fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Matches a shell-style glob against a single path segment or file name.
///
/// Only `*` and `?` are supported; `*` does not cross `/`.
#[must_use]
pub fn glob_match(pattern: &str, value: &str) -> bool {
    let mut regex = String::from("^");
    for character in pattern.chars() {
        match character {
            '*' => regex.push_str("[^/]*"),
            '?' => regex.push_str("[^/]"),
            other => regex.push_str(&regex::escape(&other.to_string())),
        }
    }
    regex.push('$');
    Regex::new(&regex).is_ok_and(|compiled| compiled.is_match(value))
}
