//! Small helpers shared by the domain modules.

use std::fs;
use std::path::{Component as PathComponent, Path, PathBuf};

use sha1::Sha1;
use sha2::Sha256;

use crate::error::{CoreError, Result};

/// Boxed future used where dyn-compatible async behaviour is needed.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Returns the lowercase hex encoding of a byte slice.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Returns the SHA-256 digest of `bytes` as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

/// Returns the git blob SHA-1 of `bytes` as lowercase hex.
///
/// This is the same object id the GitHub contents and blobs APIs report.
pub fn git_blob_sha1(bytes: &[u8]) -> String {
    use sha1::Digest as _;
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", bytes.len()).as_bytes());
    hasher.update(bytes);
    hex(&hasher.finalize())
}

/// Joins a repository-relative path to `root`, rejecting escapes.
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
pub fn read_bytes(root: &Path, relative: &str) -> Result<Vec<u8>> {
    let path = safe_join(root, relative)?;
    fs::read(&path).map_err(|source| CoreError::Read { path, source })
}

/// Reads a repository-relative file as UTF-8.
pub fn read_text(root: &Path, relative: &str) -> Result<String> {
    let path = safe_join(root, relative)?;
    fs::read_to_string(&path).map_err(|source| CoreError::Read { path, source })
}

/// Writes a repository-relative file, creating parent directories.
///
/// The write goes through a temporary file in the same directory so a crash
/// never leaves a partially written manifest behind.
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
pub fn delete_file(root: &Path, relative: &str) -> Result<()> {
    let path = safe_join(root, relative)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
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
    regex::Regex::new(&regex).is_ok_and(|compiled| compiled.is_match(value))
}

/// Escapes text for safe inclusion in a generated Markdown table.
#[must_use]
pub fn escape_markdown(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '<' | '>' | '@' | '#' | '|' | '`' | '\\' => {
                out.push('\\');
                out.push(character);
            }
            '\n' | '\r' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

/// Renders a catalog template with `{current_version}` and `{version}`.
#[must_use]
pub fn render(template: &str, current_version: &str, version: &str) -> String {
    template
        .replace("{current_version}", current_version)
        .replace("{version}", version)
}
