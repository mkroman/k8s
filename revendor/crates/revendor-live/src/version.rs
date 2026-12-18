//! Literal version formats and strict `SemVer` helpers.

use std::cmp::Ordering;
use std::fmt::{Display, Formatter, Result as FmtResult};
use std::str::FromStr;

use semver::Version;
use thiserror::Error;

use crate::validation;

/// The sole placeholder accepted in a version format template.
const VERSION_PLACEHOLDER: &str = "{version}";

/// A literal prefix/suffix format with exactly one `{version}` placeholder.
///
/// Templates are deliberately not a general template language: the only
/// placeholder is `{version}`, and the prefix and suffix are literal text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VersionFormat {
    template: String,
    prefix: String,
    suffix: String,
}

impl VersionFormat {
    /// Parses a format, kept as a compatibility alias for [`Self::try_new`].
    ///
    /// # Errors
    ///
    /// Returns [`VersionFormatError`] when the template is invalid.
    #[deprecated(note = "use VersionFormat::try_new instead")]
    pub fn new(template: impl Into<String>) -> Result<Self, VersionFormatError> {
        Self::try_new(template)
    }

    /// Parses a format such as `v{version}` or `{version}-alpine`.
    ///
    /// # Errors
    ///
    /// Returns [`VersionFormatError`] when the template lacks exactly one
    /// `{version}` placeholder, contains other braces or template syntax, or
    /// has whitespace/control characters in its literal parts.
    pub fn try_new(template: impl Into<String>) -> Result<Self, VersionFormatError> {
        let template: String = template.into();
        let Some(index) = template.find(VERSION_PLACEHOLDER) else {
            return Err(VersionFormatError::PlaceholderCount { template });
        };
        if template.rfind(VERSION_PLACEHOLDER) != Some(index) {
            return Err(VersionFormatError::PlaceholderCount { template });
        }
        let prefix = template[..index].to_owned();
        let suffix = template[index + VERSION_PLACEHOLDER.len()..].to_owned();
        validate_literal(&template, &prefix)?;
        validate_literal(&template, &suffix)?;
        Ok(Self {
            template,
            prefix,
            suffix,
        })
    }

    /// Returns the original template text.
    #[must_use]
    pub fn template(&self) -> &str {
        &self.template
    }

    /// Returns the literal prefix before `{version}`.
    #[must_use]
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// Returns the literal suffix after `{version}`.
    #[must_use]
    pub fn suffix(&self) -> &str {
        &self.suffix
    }

    /// Extracts the version token from a formatted value.
    ///
    /// # Errors
    ///
    /// Returns [`VersionFormatError`] when the value does not have the
    /// configured prefix and suffix or the captured token is not a valid
    /// single-line version token.
    pub fn parse_value<'a>(&self, value: &'a str) -> Result<&'a str, VersionFormatError> {
        let rest =
            value
                .strip_prefix(&self.prefix)
                .ok_or_else(|| VersionFormatError::Mismatch {
                    value: value.to_owned(),
                    template: self.template.clone(),
                })?;
        let token =
            rest.strip_suffix(&self.suffix)
                .ok_or_else(|| VersionFormatError::Mismatch {
                    value: value.to_owned(),
                    template: self.template.clone(),
                })?;
        validate_version_token(token)?;
        Ok(token)
    }

    /// Validates a version token and renders it into this format.
    ///
    /// # Errors
    ///
    /// Returns [`VersionFormatError::InvalidToken`] when the token is empty,
    /// contains whitespace/control characters/template syntax, or contains
    /// characters that cannot appear in a version token.
    pub fn render(&self, version: &str) -> Result<String, VersionFormatError> {
        validate_version_token(version)?;
        Ok(format!("{}{}{}", self.prefix, version, self.suffix))
    }

    /// Extracts the version token and parses it as strict `SemVer`.
    ///
    /// # Errors
    ///
    /// Returns [`VersionFormatError::Mismatch`],
    /// [`VersionFormatError::InvalidToken`], or
    /// [`VersionFormatError::InvalidSemVer`].
    pub fn parse_semver(&self, value: &str) -> Result<Version, VersionFormatError> {
        let token = self.parse_value(value)?;
        Version::parse(token).map_err(|source| VersionFormatError::InvalidSemVer {
            value: token.to_owned(),
            source,
        })
    }

    /// Renders a strict `SemVer` value into this format.
    #[must_use]
    pub fn render_semver(&self, version: &Version) -> String {
        format!("{}{}{}", self.prefix, version, self.suffix)
    }
}

impl Display for VersionFormat {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        formatter.write_str(&self.template)
    }
}

impl FromStr for VersionFormat {
    type Err = VersionFormatError;

    fn from_str(template: &str) -> Result<Self, Self::Err> {
        Self::try_new(template)
    }
}

fn validate_literal(template: &str, literal: &str) -> Result<(), VersionFormatError> {
    if literal.contains('{')
        || literal.contains('}')
        || literal.contains('$')
        || literal
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(VersionFormatError::UnsupportedSyntax {
            template: template.to_owned(),
        });
    }
    Ok(())
}

fn validate_version_token(token: &str) -> Result<(), VersionFormatError> {
    let invalid = |reason: &'static str| VersionFormatError::InvalidToken {
        token: token.to_owned(),
        reason,
    };
    if token.is_empty() {
        return Err(invalid("version token is empty"));
    }
    if validation::contains_expression(token) {
        return Err(invalid("version token contains a template expression"));
    }
    if token
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(invalid(
            "version token contains whitespace or control characters",
        ));
    }
    if !token.chars().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-' | '+')
    }) {
        return Err(invalid(
            "version token must contain only ASCII letters, digits, '.', '_', '-' or '+'",
        ));
    }
    Ok(())
}

/// Parses a strict `SemVer` string.
///
/// # Errors
///
/// Returns [`VersionFormatError::InvalidSemVer`] for anything `semver` does
/// not accept, including missing patch fields and numeric leading zeroes.
pub fn parse_semver(value: &str) -> Result<Version, VersionFormatError> {
    Version::parse(value).map_err(|source| VersionFormatError::InvalidSemVer {
        value: value.to_owned(),
        source,
    })
}

/// Compares two strict `SemVer` strings using `SemVer` precedence.
///
/// # Errors
///
/// Returns [`VersionFormatError::InvalidSemVer`] if either input is invalid.
pub fn compare_semver(left: &str, right: &str) -> Result<Ordering, VersionFormatError> {
    Ok(parse_semver(left)?.cmp(&parse_semver(right)?))
}

/// Errors raised by version format parsing and `SemVer` helpers.
#[derive(Debug, Error)]
#[must_use]
pub enum VersionFormatError {
    /// The template did not contain exactly one `{version}` placeholder.
    #[error("version format {template:?} must contain exactly one {{version}} placeholder")]
    PlaceholderCount {
        /// Offending template.
        template: String,
    },
    /// The template contained extra braces, template syntax, or whitespace.
    #[error("version format {template:?} contains unsupported template syntax or whitespace")]
    UnsupportedSyntax {
        /// Offending template.
        template: String,
    },
    /// A value did not have the configured literal prefix and suffix.
    #[error("value {value:?} does not match version format {template:?}")]
    Mismatch {
        /// Offending value.
        value: String,
        /// Configured template.
        template: String,
    },
    /// The captured version token was not acceptable.
    #[error("version token {token:?} is invalid: {reason}")]
    InvalidToken {
        /// Offending token.
        token: String,
        /// Why it was rejected.
        reason: &'static str,
    },
    /// The string was not strict `SemVer`.
    #[error("invalid SemVer {value:?}: {source}")]
    InvalidSemVer {
        /// Offending string.
        value: String,
        /// Underlying `semver` parse error.
        #[source]
        source: semver::Error,
    },
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::VersionFormat;

    #[test]
    fn parses_and_renders_literal_prefixes_and_suffixes() {
        let format = VersionFormat::try_new("v{version}").expect("format");
        assert_eq!(format.prefix(), "v");
        assert_eq!(format.suffix(), "");
        assert_eq!(format.parse_value("v3.4.3").expect("token"), "3.4.3");
        assert_eq!(format.render("3.4.4").expect("rendered"), "v3.4.4");

        let suffixed = VersionFormat::try_new("{version}-alpine").expect("format");
        assert_eq!(
            suffixed.parse_value("1.2.3-alpine").expect("token"),
            "1.2.3"
        );
        assert_eq!(suffixed.render("1.2.4").expect("rendered"), "1.2.4-alpine");
    }

    #[test]
    fn rejects_templates_other_than_one_placeholder() {
        for template in [
            "",
            "latest",
            "{version}{version}",
            "v{version}-{version}",
            "${version}",
            "${{ version }}",
            "v{other}",
            "v{version} ",
        ] {
            assert!(
                VersionFormat::try_new(template).is_err(),
                "{template:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_expression_and_invalid_version_tokens() {
        let format = VersionFormat::try_new("v{version}").expect("format");
        assert!(format.render("${TAG}").is_err());
        assert!(format.render("${{ github.ref }}").is_err());
        assert!(format.render("1.2.3 extra").is_err());
        assert!(format.parse_value("1.2.3").is_err());
        assert!(format.parse_value("v").is_err());
    }

    #[test]
    fn validates_and_compares_strict_semver() {
        assert_eq!(
            super::parse_semver("1.2.3").expect("semver").to_string(),
            "1.2.3"
        );
        assert!(super::parse_semver("1.2").is_err());
        assert!(super::parse_semver("01.2.3").is_err());
        assert_eq!(
            super::compare_semver("1.2.3", "1.10.0").expect("compare"),
            Ordering::Less
        );
        assert_eq!(
            super::compare_semver("2.0.0-rc.1", "2.0.0").expect("compare"),
            Ordering::Less
        );
    }
}
