//! Declarative repository change-scope configuration.
//!
//! The configuration lives in a repository-owned TOML file such as
//! `.github/changes.toml`. It is validated eagerly so a bad selector or glob
//! fails the command instead of silently skipping work.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::glob::PathPattern;
use super::model::ScopeName;

/// The supported changes configuration schema version.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// A validated repository change-scope configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangesConfig {
    scopes: BTreeMap<ScopeName, Scope>,
}

impl ChangesConfig {
    /// Parses and validates configuration from TOML text.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] when the TOML is malformed, contains unknown
    /// fields, or fails semantic validation.
    pub fn parse(source: &str) -> Result<Self, ConfigError> {
        parse_source(source, None)
    }

    /// Reads, parses and validates configuration from `path`.
    ///
    /// The path must be a clean relative or absolute path without `.` or `..`
    /// components.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] when the path contains dot components, the file
    /// cannot be read, the TOML is malformed, contains unknown fields, or
    /// fails semantic validation.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        validate_config_path(path)?;
        let source = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        parse_source(&source, Some(path))
    }

    /// Returns the configured scopes, sorted by name.
    #[must_use]
    pub const fn scopes(&self) -> &BTreeMap<ScopeName, Scope> {
        &self.scopes
    }

    /// Looks up a configured scope.
    #[must_use]
    pub fn scope(&self, name: &ScopeName) -> Option<&Scope> {
        self.scopes.get(name)
    }

    /// Returns the configured scope names in sorted order.
    #[must_use]
    pub fn scope_names(&self) -> Vec<&str> {
        self.scopes.keys().map(ScopeName::as_str).collect()
    }
}

/// One configured change scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    selector: Selector,
    full_on: Vec<PathPattern>,
}

impl Scope {
    /// Returns the selector used to map changed paths to targets.
    #[must_use]
    pub const fn selector(&self) -> &Selector {
        &self.selector
    }

    /// Returns the selector kind.
    #[must_use]
    pub const fn selector_kind(&self) -> SelectorKind {
        self.selector.kind()
    }

    /// Returns the shared inputs that force a full run.
    #[must_use]
    pub fn full_on(&self) -> &[PathPattern] {
        &self.full_on
    }
}

/// The selector a scope applies to changed paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    /// Match changed paths against include and exclude globs.
    Paths {
        /// Paths that trigger the scope.
        include: Vec<PathPattern>,
        /// Paths ignored even when they match `include`.
        exclude: Vec<PathPattern>,
    },
    /// Discover Helm chart directories containing `Chart.yaml`.
    Charts,
    /// Discover Kustomization directories containing `kustomization.yaml` or
    /// `kustomization.yml`.
    Kustomizations,
}

impl Selector {
    /// Returns the selector kind.
    #[must_use]
    pub const fn kind(&self) -> SelectorKind {
        match self {
            Self::Paths { .. } => SelectorKind::Paths,
            Self::Charts => SelectorKind::Charts,
            Self::Kustomizations => SelectorKind::Kustomizations,
        }
    }
}

/// The kind of a scope selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectorKind {
    /// Path include/exclude matching.
    Paths,
    /// Chart directory discovery.
    Charts,
    /// Kustomization root discovery.
    Kustomizations,
}

impl SelectorKind {
    /// Returns the lowercase configuration spelling of the selector.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Paths => "paths",
            Self::Charts => "charts",
            Self::Kustomizations => "kustomizations",
        }
    }
}

/// Validates that a changes configuration path has no `.` or `..` components.
///
/// Configuration paths must be clean relative or absolute paths so that OS
/// loading and repository-relative tracking inspect the same raw path
/// components. Dot components are rejected before reading so a symlinked
/// component cannot redirect loading while lexical normalization tracks a
/// different file.
///
/// # Errors
///
/// Returns [`ConfigError::InvalidPath`] when the path is empty or contains a
/// `.` or `..` component.
pub fn validate_config_path(path: &Path) -> Result<(), ConfigError> {
    validate_config_path_components(path).map_err(|message| ConfigError::InvalidPath {
        path: path.to_path_buf(),
        message,
    })
}

fn validate_config_path_components(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("path is empty".to_owned());
    }
    for segment in path
        .as_os_str()
        .as_encoded_bytes()
        .split(|byte| is_path_separator(*byte))
    {
        if segment == b"." || segment == b".." {
            return Err(
                "path must be a clean relative or absolute path without '.' or '..' components"
                    .to_owned(),
            );
        }
    }
    Ok(())
}

const fn is_path_separator(byte: u8) -> bool {
    byte == b'/' || (cfg!(windows) && byte == b'\\')
}

/// An error loading or validating changes configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// The configuration path contains dot components.
    #[error("invalid changes config path {path}: {message}")]
    InvalidPath {
        /// The configuration path.
        path: PathBuf,
        /// A description of the path validation failure.
        message: String,
    },
    /// The configuration file could not be read.
    #[error("failed to read changes config {path}: {source}")]
    Read {
        /// The configuration path.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The configuration file is invalid.
    #[error("invalid changes config {path}: {message}")]
    InvalidFile {
        /// The configuration path.
        path: PathBuf,
        /// A description of the validation failure.
        message: String,
    },
    /// Configuration text is invalid.
    #[error("invalid changes config: {message}")]
    Invalid {
        /// A description of the validation failure.
        message: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    schema_version: u32,
    #[serde(default)]
    scopes: BTreeMap<String, RawScope>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawScope {
    selector: RawSelector,
    #[serde(default)]
    include: Option<Vec<String>>,
    #[serde(default)]
    exclude: Option<Vec<String>>,
    #[serde(default)]
    full_on: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawSelector {
    Paths,
    Charts,
    Kustomizations,
}

fn parse_source(source: &str, path: Option<&Path>) -> Result<ChangesConfig, ConfigError> {
    let raw: RawConfig =
        toml::from_str(source).map_err(|error| invalid(path, error.to_string()))?;
    validate(raw).map_err(|message| invalid(path, message))
}

fn invalid(path: Option<&Path>, message: String) -> ConfigError {
    match path {
        Some(path) => ConfigError::InvalidFile {
            path: path.to_path_buf(),
            message,
        },
        None => ConfigError::Invalid { message },
    }
}

fn validate(raw: RawConfig) -> Result<ChangesConfig, String> {
    if raw.schema_version != CONFIG_SCHEMA_VERSION {
        return Err(format!(
            "unsupported schema_version {}; expected {}",
            raw.schema_version, CONFIG_SCHEMA_VERSION
        ));
    }

    let mut scopes = BTreeMap::new();
    for (name, raw_scope) in raw.scopes {
        let scope_name =
            ScopeName::new(name.clone()).map_err(|error| format!("scope {name:?}: {error}"))?;
        let full_on = compile_patterns(&name, "full_on", &raw_scope.full_on)?;
        let selector = match raw_scope.selector {
            RawSelector::Paths => {
                let include = raw_scope
                    .include
                    .as_deref()
                    .ok_or_else(|| format!("scope {name:?}: paths selector requires include"))?;
                if include.is_empty() {
                    return Err(format!(
                        "scope {name:?}: paths selector requires a non-empty include list"
                    ));
                }
                let include = compile_patterns(&name, "include", include)?;
                let exclude = compile_patterns(
                    &name,
                    "exclude",
                    raw_scope.exclude.as_deref().unwrap_or(&[]),
                )?;
                Selector::Paths { include, exclude }
            }
            RawSelector::Charts => {
                reject_path_fields(&name, &raw_scope)?;
                Selector::Charts
            }
            RawSelector::Kustomizations => {
                reject_path_fields(&name, &raw_scope)?;
                Selector::Kustomizations
            }
        };
        scopes.insert(scope_name, Scope { selector, full_on });
    }

    Ok(ChangesConfig { scopes })
}

fn reject_path_fields(name: &str, scope: &RawScope) -> Result<(), String> {
    if scope.include.is_some() {
        return Err(format!("scope {name:?}: selector does not accept include"));
    }
    if scope.exclude.is_some() {
        return Err(format!("scope {name:?}: selector does not accept exclude"));
    }
    Ok(())
}

fn compile_patterns(
    scope: &str,
    field: &str,
    patterns: &[String],
) -> Result<Vec<PathPattern>, String> {
    patterns
        .iter()
        .map(|pattern| {
            PathPattern::parse(pattern).map_err(|error| {
                format!("scope {scope:?} field {field}: invalid pattern {pattern:?}: {error}")
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{ChangesConfig, ConfigError, SelectorKind, validate_config_path};

    const UNSUPPORTED_SCHEMA: &str = "schema_version = 2\n";

    #[test]
    fn parses_all_selectors() {
        let config = ChangesConfig::parse(
            r#"
schema_version = 1

[scopes.yaml]
selector = "paths"
include = ["**/*.yaml", "hack/ci/*.sh"]
exclude = [".github/workflows/**"]
full_on = ["shared.txt"]

[scopes.helm]
selector = "charts"
full_on = ["apps/values.yaml"]

[scopes.kustomize]
selector = "kustomizations"
"#,
        )
        .expect("valid config");

        assert_eq!(config.scope_names(), vec!["helm", "kustomize", "yaml"]);
        let helm_name: super::ScopeName = "helm".parse().expect("scope name");
        let helm = &config.scopes()[&helm_name];
        assert_eq!(helm.selector_kind(), SelectorKind::Charts);
        assert_eq!(helm.full_on().len(), 1);
        assert_eq!(helm.full_on()[0].as_str(), "apps/values.yaml");

        let yaml_name: super::ScopeName = "yaml".parse().expect("scope name");
        let yaml = &config.scopes()[&yaml_name];
        assert_eq!(yaml.selector_kind(), SelectorKind::Paths);
        assert_eq!(yaml.full_on().len(), 1);
    }

    #[test]
    fn rejects_wrong_schema_version() {
        let error = ChangesConfig::parse(UNSUPPORTED_SCHEMA).expect_err("unsupported schema");
        assert!(error.to_string().contains("unsupported schema_version"));
    }

    #[test]
    fn rejects_unknown_fields_and_selectors() {
        for source in [
            "schema_version = 1\nunknown = true\n",
            "schema_version = 1\n[scopes.x]\nselector = \"paths\"\ninclude = [\"a\"]\nunknown = true\n",
            "schema_version = 1\n[scopes.x]\nselector = \"nope\"\n",
            "schema_version = 1\n[scopes.x]\ninclude = [\"a\"]\n",
        ] {
            assert!(
                ChangesConfig::parse(source).is_err(),
                "expected failure for {source:?}"
            );
        }
    }

    #[test]
    fn validates_selector_specific_fields() {
        for source in [
            "schema_version = 1\n[scopes.x]\nselector = \"paths\"\n",
            "schema_version = 1\n[scopes.x]\nselector = \"paths\"\ninclude = []\n",
            "schema_version = 1\n[scopes.x]\nselector = \"charts\"\ninclude = [\"a\"]\n",
            "schema_version = 1\n[scopes.x]\nselector = \"kustomizations\"\nexclude = [\"a\"]\n",
        ] {
            assert!(
                ChangesConfig::parse(source).is_err(),
                "expected failure for {source:?}"
            );
        }
    }

    #[test]
    fn validates_patterns_at_parse_time() {
        for source in [
            "schema_version = 1\n[scopes.x]\nselector = \"charts\"\nfull_on = [\"/abs\"]\n",
            "schema_version = 1\n[scopes.x]\nselector = \"paths\"\ninclude = [\"a/**b\"]\n",
            "schema_version = 1\n[scopes.x]\nselector = \"paths\"\ninclude = [\"a\"]\nexclude = [\"../b\"]\n",
        ] {
            let error = ChangesConfig::parse(source).expect_err("invalid pattern");
            assert!(error.to_string().contains("invalid pattern"));
        }
    }

    #[test]
    fn rejects_empty_scope_names() {
        let error =
            ChangesConfig::parse("schema_version = 1\n[scopes.\"\"]\nselector = \"charts\"\n")
                .expect_err("empty scope name");
        assert!(matches!(error, ConfigError::Invalid { .. }));
    }

    #[test]
    fn accepts_clean_relative_and_absolute_config_paths_without_reading() {
        for path in [
            Path::new(".github/changes.toml"),
            Path::new("config/changes.toml"),
            Path::new("/repo/.github/changes.toml"),
        ] {
            validate_config_path(path).unwrap_or_else(|error| {
                panic!("clean path {} rejected: {error}", path.display());
            });
        }
    }

    #[test]
    fn rejects_dot_component_config_paths_before_reading() {
        for path in [
            ".",
            "./.github/changes.toml",
            "sub/../.github/changes.toml",
            "sub/./.github/changes.toml",
            "..",
            "../changes.toml",
            "/repo/sub/../.github/changes.toml",
            "/repo/./.github/changes.toml",
        ] {
            let path = Path::new(path);
            let error = validate_config_path(path).expect_err("dot component path must fail");
            assert!(
                matches!(error, ConfigError::InvalidPath { .. }),
                "unexpected error for {}: {error}",
                path.display()
            );
            assert!(error.to_string().contains("'.' or '..'"), "{error}");
            let load_error = ChangesConfig::load(path)
                .expect_err("dot component config load must fail before reading");
            assert!(
                matches!(load_error, ConfigError::InvalidPath { .. }),
                "unexpected load error for {}: {load_error}",
                path.display()
            );
        }
    }
}
