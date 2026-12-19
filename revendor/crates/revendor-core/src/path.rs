//! Repository-relative paths: containment, I/O, and matching.

use std::fs;
use std::io::ErrorKind;
use std::path::{Component as PathComponent, Path, PathBuf};

use globset::{Error as GlobError, GlobBuilder, GlobMatcher};
use tempfile::{Builder as TempFileBuilder, PersistError};

use crate::error::{CoreError, Result};

/// Returns why `value` is not a normalized repository-relative path, if any.
///
/// Rejects empty paths, surrounding or embedded whitespace and control
/// characters, leading or trailing slashes, backslashes, empty segments, and
/// `.` or `..` segments.
pub(crate) fn relative_path_problem(value: &str) -> Option<&'static str> {
    if value.is_empty() {
        return Some("path must not be empty");
    }
    if value.trim() != value {
        return Some("path must not have surrounding whitespace");
    }
    if value
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Some("path must not contain whitespace or control characters");
    }
    if value.contains('\\') {
        return Some("path must use forward slashes");
    }
    if value.starts_with('/') {
        return Some("path must be repository-relative");
    }
    if value.ends_with('/') {
        return Some("path must not end with a slash");
    }
    if value.split('/').any(str::is_empty) {
        return Some("path must not contain empty segments");
    }
    if value
        .split('/')
        .any(|segment| segment == "." || segment == "..")
    {
        return Some("path must not contain '.' or '..' segments");
    }
    None
}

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
/// The write goes through a temporary file in the destination directory, is
/// flushed to disk and atomically persisted so readers see either the old or
/// the new file. The temporary file is cleaned up on normal error paths; an
/// abrupt process kill before rename may leave a temporary file behind. The
/// parent directory is not fsynced.
///
/// # Errors
///
/// Returns [`CoreError::UnsafePath`] for an escaping path and
/// [`CoreError::Write`] when the file or its directory cannot be written.
pub fn write_file(root: &Path, relative: &str, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;

    let path = safe_join(root, relative)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| CoreError::Write {
        path: parent.to_path_buf(),
        source,
    })?;
    let existing_permissions = fs::symlink_metadata(&path)
        .ok()
        .filter(|metadata| metadata.file_type().is_file())
        .map(|metadata| metadata.permissions());
    let mut builder = TempFileBuilder::new();
    builder.prefix(".revendor-tmp-");
    #[cfg(unix)]
    if existing_permissions.is_none() {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut temp = builder
        .tempfile_in(parent)
        .map_err(|source| CoreError::Write {
            path: path.clone(),
            source,
        })?;
    temp.write_all(bytes).map_err(|source| CoreError::Write {
        path: path.clone(),
        source,
    })?;
    if let Some(permissions) = existing_permissions {
        temp.as_file()
            .set_permissions(permissions)
            .map_err(|source| CoreError::Write {
                path: path.clone(),
                source,
            })?;
    }
    temp.as_file()
        .sync_all()
        .map_err(|source| CoreError::Write {
            path: path.clone(),
            source,
        })?;
    if let Err(error) = temp.persist(&path) {
        let PersistError { error, file } = error;
        drop(file);
        return Err(CoreError::Write {
            path,
            source: error,
        });
    }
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
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Compiles a shell-style glob for repository-relative paths.
///
/// `*` and `?` do not cross `/`. A `**` path component matches across
/// directory boundaries; a trailing `**` requires the preceding slash to be
/// present (so `foo/**` matches descendants of `foo`, not `foo` itself).
/// Backslashes are literal.
///
/// # Errors
///
/// Returns [`CoreError::InvalidGlob`] when `pattern` is not a valid glob.
pub fn compile_glob(pattern: &str) -> Result<GlobMatcher> {
    try_compile_glob(pattern).map_err(|source| CoreError::InvalidGlob {
        pattern: pattern.to_owned(),
        source,
    })
}

/// Compiles a path glob, exposing the glob parser error.
pub(crate) fn try_compile_glob(pattern: &str) -> std::result::Result<GlobMatcher, GlobError> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .backslash_escape(false)
        .build()
        .map(|glob| glob.compile_matcher())
}

/// Returns whether `pattern` is an allowed repository path glob.
///
/// This keeps catalog patterns to a conservative subset of glob syntax and
/// rejects glob syntax that `globset` otherwise accepts, such as character
/// classes and brace alternates.
pub(crate) fn valid_path_pattern(pattern: &str) -> bool {
    if pattern.is_empty()
        || pattern.chars().any(|character| {
            !(character.is_ascii_alphanumeric()
                || matches!(character, '-' | '_' | '.' | '/' | '*' | '?'))
        })
    {
        return false;
    }
    if pattern.starts_with('/') || pattern.ends_with('/') {
        return false;
    }
    pattern
        .split('/')
        .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
        && try_compile_glob(pattern).is_ok()
}

/// Matches a shell-style glob against a repository-relative path or file name.
///
/// `*` and `?` do not cross `/`; `**` matches zero or more path segments.
/// Invalid patterns never match; use [`compile_glob`] to surface the parse
/// error.
#[must_use]
pub fn glob_match(pattern: &str, value: &str) -> bool {
    try_compile_glob(pattern).is_ok_and(|compiled| compiled.is_match(value))
}

#[cfg(test)]
mod tests {
    use crate::error::CoreError;

    #[test]
    fn glob_match_preserves_path_glob_semantics() {
        assert!(super::glob_match("**/foo", "foo"));
        assert!(super::glob_match("**/foo", "a/foo"));
        assert!(super::glob_match("**/foo", "a/b/foo"));
        assert!(!super::glob_match("**/foo", "a/foobar"));

        assert!(super::glob_match("foo/**", "foo/bar"));
        assert!(super::glob_match("foo/**", "foo/bar/baz"));
        assert!(!super::glob_match("foo/**", "foo"));

        assert!(super::glob_match("a/**/b", "a/b"));
        assert!(super::glob_match("a/**/b", "a/x/b"));
        assert!(super::glob_match("a/**/b", "a/x/y/b"));

        assert!(super::glob_match("**", "a/b/c"));
        assert!(super::glob_match("*", "values.yaml"));
        assert!(!super::glob_match("*", "apps/values.yaml"));
        assert!(super::glob_match(
            "apps/?/values.yaml",
            "apps/a/values.yaml"
        ));
        assert!(!super::glob_match(
            "apps/?/values.yaml",
            "apps/ab/values.yaml"
        ));
        assert!(!super::glob_match(
            "apps/?/values.yaml",
            "apps//values.yaml"
        ));
    }

    #[test]
    fn glob_match_handles_dotfiles_and_literal_backslashes() {
        assert!(super::glob_match("*", ".gitignore"));
        assert!(super::glob_match("**/.*", ".gitignore"));
        assert!(super::glob_match("**/.*", "apps/.gitignore"));
        assert!(super::glob_match("apps/?", "apps/a"));
        assert!(super::glob_match(r"a\b", r"a\b"));
        assert!(!super::glob_match(r"a\b", "ab"));
    }

    #[test]
    fn invalid_glob_patterns_return_a_typed_error_and_do_not_match() {
        for pattern in ["[", "{a,b"] {
            let error = super::compile_glob(pattern).expect_err("invalid glob");
            assert!(
                matches!(&error, CoreError::InvalidGlob { .. }),
                "invalid glob {pattern:?} must return a typed error, got {error:?}"
            );
            assert!(!super::glob_match(pattern, pattern));
        }
    }

    #[test]
    fn write_file_creates_and_overwrites_atomically_without_leftovers() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        super::write_file(root, "nested/manifest.yaml", b"first\n").expect("write");
        assert_eq!(
            std::fs::read(root.join("nested/manifest.yaml")).expect("read"),
            b"first\n"
        );
        super::write_file(root, "nested/manifest.yaml", b"second\n").expect("overwrite");
        assert_eq!(
            std::fs::read(root.join("nested/manifest.yaml")).expect("read"),
            b"second\n"
        );
        let entries: Vec<_> = std::fs::read_dir(root.join("nested"))
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(entries, vec!["manifest.yaml"]);
    }

    #[test]
    fn write_file_cleans_up_the_temporary_file_on_failure() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::create_dir(root.join("manifest.yaml")).expect("directory at target");
        let error =
            super::write_file(root, "manifest.yaml", b"contents").expect_err("cannot replace dir");
        assert!(
            matches!(&error, CoreError::Write { .. }),
            "writing over a directory must return a write error, got {error:?}"
        );
        assert!(root.join("manifest.yaml").is_dir());
        let leftovers: Vec<_> = std::fs::read_dir(root)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| name.starts_with(".revendor-tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporary files left behind: {leftovers:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_file_preserves_existing_permissions() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let target = root.join("manifest.yaml");
        std::fs::write(&target, b"old\n").expect("seed");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640))
            .expect("set permissions");
        super::write_file(root, "manifest.yaml", b"new\n").expect("overwrite");
        let mode = std::fs::metadata(&target)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o640);
    }
}
