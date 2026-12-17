//! Content-addressed OCI digests.

use std::fmt::{Display, Formatter, Result as FmtResult};
use std::str::FromStr;

use thiserror::Error;

/// A validated `sha256:` digest with 64 lowercase hexadecimal digits.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest(String);

impl Digest {
    /// Parses and validates a digest.
    ///
    /// # Errors
    ///
    /// Returns [`DigestError`] unless the value is `sha256:` followed by
    /// exactly 64 lowercase hexadecimal characters.
    pub fn parse(value: &str) -> Result<Self, DigestError> {
        let Some(hex) = value.strip_prefix("sha256:") else {
            return Err(DigestError::Prefix {
                value: value.to_owned(),
            });
        };
        if hex.len() != 64 {
            return Err(DigestError::Length {
                value: value.to_owned(),
                actual: hex.len(),
            });
        }
        if !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(DigestError::Hex {
                value: value.to_owned(),
            });
        }
        Ok(Self(value.to_owned()))
    }

    /// Returns the digest text including its `sha256:` prefix.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for Digest {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FmtResult {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for Digest {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl FromStr for Digest {
    type Err = DigestError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// Errors raised while validating an OCI digest.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[must_use]
pub enum DigestError {
    /// The digest did not start with `sha256:`.
    #[error("digest {value:?} must start with sha256:")]
    Prefix {
        /// The offending value.
        value: String,
    },
    /// The hexadecimal payload had the wrong length.
    #[error("digest {value:?} has {actual} hex digits, expected 64")]
    Length {
        /// The offending value.
        value: String,
        /// Actual number of hex digits.
        actual: usize,
    },
    /// The hexadecimal payload contained non-lowercase or non-hex digits.
    #[error("digest {value:?} must contain 64 lowercase hexadecimal digits")]
    Hex {
        /// The offending value.
        value: String,
    },
}

#[cfg(test)]
mod tests {
    use super::{Digest, DigestError};

    const VALID: &str = "sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4";

    #[test]
    fn accepts_a_lowercase_sha256_digest() {
        let digest = Digest::parse(VALID).expect("valid digest");
        assert_eq!(digest.as_str(), VALID);
        assert_eq!(digest.to_string(), VALID);
    }

    #[test]
    fn rejects_bad_digest_shapes() {
        for value in [
            "",
            "sha256:abc",
            "sha512:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4",
            "sha256:66A6306DB78BF2DBF3487F293AA8D6990D8E506FDFFAB9CC43FE422BECF886E4",
            "sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886eg",
        ] {
            assert!(Digest::parse(value).is_err(), "{value} must be rejected");
        }
        assert!(matches!(
            Digest::parse("sha256:abc"),
            Err(DigestError::Length { actual: 3, .. })
        ));
    }
}
