//! Output model for change-scope evaluation.

use std::fmt;
use std::str::FromStr;

use astrarium_suite::Revision;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The schema version of the `astrarium changes --json` report.
pub const REPORT_SCHEMA_VERSION: u32 = 1;

/// A validated change-scope name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScopeName(String);

impl ScopeName {
    /// Creates a scope name.
    ///
    /// # Errors
    ///
    /// Returns [`ScopeNameError`] when the name is empty, too long, or
    /// contains whitespace or control characters.
    pub fn new(value: impl Into<String>) -> Result<Self, ScopeNameError> {
        let value: String = value.into();
        if value.is_empty() {
            return Err(ScopeNameError::Empty);
        }
        if value.len() > 128 {
            return Err(ScopeNameError::TooLong);
        }
        if value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(ScopeNameError::Invalid(value));
        }
        Ok(Self(value))
    }

    /// Returns the scope name as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ScopeName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for ScopeName {
    type Err = ScopeNameError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// An invalid change-scope name.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ScopeNameError {
    /// The name is empty.
    #[error("change scope name must not be empty")]
    Empty,
    /// The name is longer than the supported limit.
    #[error("change scope name must be at most 128 bytes")]
    TooLong,
    /// The name contains whitespace or control characters.
    #[error("change scope name {0:?} must not contain whitespace or control characters")]
    Invalid(String),
}

/// A normalized repository-relative file path.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RepoPath(String);

impl RepoPath {
    /// Creates a normalized repository-relative path.
    ///
    /// # Errors
    ///
    /// Returns [`PathValueError`] when the path is empty, absolute, contains
    /// `.` or `..` segments, or is otherwise not normalized.
    pub fn new(value: impl Into<String>) -> Result<Self, PathValueError> {
        validate_path(value.into(), "repository path", false).map(Self)
    }

    /// Returns the path as a forward-slash string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns true when this path matches `pattern`.
    #[must_use]
    pub fn matches(&self, pattern: &super::glob::PathPattern) -> bool {
        pattern.matches(&self.0)
    }
}

impl fmt::Display for RepoPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for RepoPath {
    type Err = PathValueError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// A repository-relative chart or Kustomization root passed as a target.
///
/// The repository root is represented by `.`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Target(String);

impl Target {
    /// Creates a normalized repository-relative target directory.
    ///
    /// # Errors
    ///
    /// Returns [`PathValueError`] when the path is empty, absolute, contains
    /// `.` or `..` segments, or is otherwise not normalized.
    pub fn new(value: impl Into<String>) -> Result<Self, PathValueError> {
        validate_path(value.into(), "target path", true).map(Self)
    }

    /// Returns the target directory as a forward-slash string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns true when `path` is inside this target directory.
    #[must_use]
    pub fn contains(&self, path: &RepoPath) -> bool {
        if self.0 == "." {
            return true;
        }
        let path = path.as_str();
        path == self.0
            || path
                .strip_prefix(&self.0)
                .is_some_and(|remainder| remainder.starts_with('/'))
    }

    pub(crate) fn depth(&self) -> usize {
        if self.0 == "." {
            0
        } else {
            self.0.split('/').count()
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for Target {
    type Err = PathValueError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// An invalid repository path or target.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("invalid {kind} {value:?}: {reason}")]
pub struct PathValueError {
    /// The kind of path that was rejected.
    pub kind: &'static str,
    /// The rejected value.
    pub value: String,
    /// A short explanation of the validation rule that failed.
    pub reason: &'static str,
}

fn validate_path(
    value: String,
    kind: &'static str,
    allow_root_dot: bool,
) -> Result<String, PathValueError> {
    let error = |reason: &'static str| PathValueError {
        kind,
        value: value.clone(),
        reason,
    };
    if value.is_empty() {
        return Err(error("must not be empty"));
    }
    if value.len() > 4096 {
        return Err(error("must be at most 4096 bytes"));
    }
    if value.chars().any(char::is_control) {
        return Err(error("must not contain control characters"));
    }
    if value.contains('\\') {
        return Err(error("must use '/' as the path separator"));
    }
    if value.starts_with('/') || value.ends_with('/') || value.contains("//") {
        return Err(error("must be a normalized relative path"));
    }
    if value == "." {
        if allow_root_dot {
            return Ok(value);
        }
        return Err(error("must not be the repository root"));
    }
    for segment in value.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(error("must not contain empty, '.' or '..' segments"));
        }
    }
    Ok(value)
}

/// The decision for a change scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Nothing relevant changed.
    Skip,
    /// Run the selected targets.
    Run,
    /// Run the whole scope.
    RunFull,
}

impl Decision {
    /// Returns the lowercase JSON spelling of the decision.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::Run => "run",
            Self::RunFull => "run_full",
        }
    }
}

/// Why a scope was selected or marked uncertain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reason {
    /// Changed paths matched the scope's selector.
    Changed {
        /// The relevant repository-relative paths.
        paths: Vec<RepoPath>,
    },
    /// A shared input in `full_on` changed.
    FullOn {
        /// The changed shared input paths.
        paths: Vec<RepoPath>,
    },
    /// The resolved changes configuration file changed.
    ConfigChanged {
        /// The resolved configuration path.
        paths: Vec<RepoPath>,
    },
    /// A chart or Kustomization root that existed in the base tree is gone in
    /// the head tree.
    UnitRemoved {
        /// The removed or moved roots.
        units: Vec<Target>,
    },
    /// `--all` forced a full run.
    All,
    /// Git history, tree discovery or event resolution could not prove a
    /// reliable diff, so the scope runs in full.
    Uncertain {
        /// A diagnostic explaining the uncertainty.
        message: String,
    },
}

impl fmt::Display for Reason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed { paths } => write!(formatter, "changed ({})", display_items(paths)),
            Self::FullOn { paths } => write!(formatter, "full_on ({})", display_items(paths)),
            Self::ConfigChanged { paths } => {
                write!(formatter, "config_changed ({})", display_items(paths))
            }
            Self::UnitRemoved { units } => {
                write!(formatter, "unit_removed ({})", display_items(units))
            }
            Self::All => formatter.write_str("all"),
            Self::Uncertain { message } => write!(formatter, "uncertain ({message})"),
        }
    }
}

fn display_items<T: fmt::Display>(items: &[T]) -> String {
    const MAX_ITEMS: usize = 3;
    let mut parts = items
        .iter()
        .take(MAX_ITEMS)
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    if items.len() > MAX_ITEMS {
        parts.push(format!("+{} more", items.len() - MAX_ITEMS));
    }
    parts.join(", ")
}

/// The result of evaluating one change scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeReport {
    /// The report schema version (`1`).
    pub schema_version: u32,
    /// The evaluated scope name.
    pub scope: ScopeName,
    /// The resolved base commit, when known.
    pub base: Option<Revision>,
    /// The resolved head commit, when known.
    pub head: Option<Revision>,
    /// The scope decision.
    pub decision: Decision,
    /// The sorted chart or Kustomization targets for a `run` decision.
    pub targets: Vec<Target>,
    /// Whether Git or event resolution was uncertain.
    pub uncertain: bool,
    /// The reasons for the decision.
    pub reasons: Vec<Reason>,
}
