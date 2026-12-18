//! Repository-relative path glob matching.
//!
//! Patterns use `/` as the path separator and support three metacharacters:
//! `*` matches any sequence of characters within one path segment, `?` matches
//! one character within a segment (except `/`), and a whole `**` segment
//! matches zero or more path segments. A trailing `/**` matches paths strictly
//! beneath the preceding directory.

use thiserror::Error;

/// An invalid repository-relative path pattern.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PatternError {
    /// The pattern is empty.
    #[error("path pattern must not be empty")]
    Empty,
    /// The pattern starts or ends with `/`.
    #[error("path pattern {pattern:?} must not start or end with '/'")]
    EdgeSlash {
        /// The rejected pattern.
        pattern: String,
    },
    /// The pattern contains an empty segment such as `//`.
    #[error("path pattern {pattern:?} must not contain empty path segments")]
    EmptySegment {
        /// The rejected pattern.
        pattern: String,
    },
    /// The pattern contains a backslash.
    #[error("path pattern {pattern:?} must use '/' as the path separator")]
    Backslash {
        /// The rejected pattern.
        pattern: String,
    },
    /// The pattern contains a `.` or `..` segment.
    #[error("path pattern segment {segment:?} must not be '.' or '..'")]
    DotSegment {
        /// The rejected segment.
        segment: String,
    },
    /// `**` appears inside a segment instead of as a whole segment.
    #[error(
        "path pattern {pattern:?} contains '**' inside segment {segment:?}; '**' must be a whole path segment"
    )]
    DoubleStarInSegment {
        /// The rejected pattern.
        pattern: String,
        /// The segment containing `**`.
        segment: String,
    },
    /// The pattern contains a control character.
    #[error("path pattern {pattern:?} must not contain control characters")]
    ControlCharacter {
        /// The rejected pattern.
        pattern: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PatternSegment {
    DoubleStar,
    Segment(String),
}

/// A validated repository-relative path glob.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathPattern {
    raw: String,
    segments: Vec<PatternSegment>,
}

impl PathPattern {
    /// Parses and validates a repository-relative path pattern.
    ///
    /// # Errors
    ///
    /// Returns [`PatternError`] when the pattern is empty, uses an absolute or
    /// non-normalized path, contains a backslash or control character, or uses
    /// `**` inside a segment instead of as a whole segment.
    pub fn parse(raw: &str) -> Result<Self, PatternError> {
        if raw.is_empty() {
            return Err(PatternError::Empty);
        }
        if raw.chars().any(char::is_control) {
            return Err(PatternError::ControlCharacter {
                pattern: raw.to_owned(),
            });
        }
        if raw.contains('\\') {
            return Err(PatternError::Backslash {
                pattern: raw.to_owned(),
            });
        }
        if raw.starts_with('/') || raw.ends_with('/') {
            return Err(PatternError::EdgeSlash {
                pattern: raw.to_owned(),
            });
        }
        if raw.contains("//") {
            return Err(PatternError::EmptySegment {
                pattern: raw.to_owned(),
            });
        }

        let mut segments = Vec::new();
        for segment in raw.split('/') {
            if segment.is_empty() {
                return Err(PatternError::EmptySegment {
                    pattern: raw.to_owned(),
                });
            }
            if segment == "." || segment == ".." {
                return Err(PatternError::DotSegment {
                    segment: segment.to_owned(),
                });
            }
            if segment == "**" {
                segments.push(PatternSegment::DoubleStar);
            } else {
                if segment.contains("**") {
                    return Err(PatternError::DoubleStarInSegment {
                        pattern: raw.to_owned(),
                        segment: segment.to_owned(),
                    });
                }
                segments.push(PatternSegment::Segment(segment.to_owned()));
            }
        }

        Ok(Self {
            raw: raw.to_owned(),
            segments,
        })
    }

    /// Returns the pattern source.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Returns true when the normalized repository-relative `path` matches.
    #[must_use]
    pub fn matches(&self, path: &str) -> bool {
        if path.is_empty()
            || path.starts_with('/')
            || path.ends_with('/')
            || path.contains('\\')
            || path.chars().any(char::is_control)
        {
            return false;
        }
        let path_segments: Vec<&str> = path.split('/').collect();
        if path_segments
            .iter()
            .any(|segment| segment.is_empty() || *segment == "." || *segment == "..")
        {
            return false;
        }
        self.matches_segments(&path_segments)
    }

    fn matches_segments(&self, path: &[&str]) -> bool {
        let pattern_len = self.segments.len();
        let path_len = path.len();
        let mut matched = vec![vec![false; path_len + 1]; pattern_len + 1];
        matched[pattern_len][path_len] = true;

        for pattern_index in (0..pattern_len).rev() {
            for path_index in (0..=path_len).rev() {
                let value = match &self.segments[pattern_index] {
                    PatternSegment::DoubleStar => {
                        if pattern_index + 1 == pattern_len {
                            // A trailing `/**` only matches paths below the
                            // directory, not the directory entry itself.
                            path_index < path_len
                        } else {
                            matched[pattern_index + 1][path_index]
                                || (path_index < path_len && matched[pattern_index][path_index + 1])
                        }
                    }
                    PatternSegment::Segment(segment) => {
                        path_index < path_len
                            && match_segment(segment, path[path_index])
                            && matched[pattern_index + 1][path_index + 1]
                    }
                };
                matched[pattern_index][path_index] = value;
            }
        }

        matched[0][0]
    }
}

fn match_segment(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let mut previous = vec![false; text.len() + 1];
    previous[0] = true;

    for character in pattern {
        let mut current = vec![false; text.len() + 1];
        if character == '*' {
            current[0] = previous[0];
            for index in 1..=text.len() {
                current[index] = previous[index] || current[index - 1];
            }
        } else if character == '?' {
            current[1..].copy_from_slice(&previous[..text.len()]);
        } else {
            for index in 1..=text.len() {
                if previous[index - 1] && text[index - 1] == character {
                    current[index] = true;
                }
            }
        }
        previous = current;
    }

    previous[text.len()]
}

#[cfg(test)]
mod tests {
    use super::PathPattern;

    fn matches(pattern: &str, path: &str) -> bool {
        PathPattern::parse(pattern)
            .expect("valid pattern")
            .matches(path)
    }

    #[test]
    fn exact_and_single_segment_patterns() {
        assert!(matches("apps/values.yaml", "apps/values.yaml"));
        assert!(!matches("apps/values.yaml", "apps/other.yaml"));
        assert!(matches("*.yaml", "values.yaml"));
        assert!(!matches("*.yaml", "apps/values.yaml"));
        assert!(matches("hack/ci/*.sh", "hack/ci/lint-yaml.sh"));
        assert!(!matches("hack/ci/*.sh", "hack/ci/nested/lint.sh"));
        assert!(matches("chart-?.yaml", "chart-a.yaml"));
        assert!(!matches("chart-?.yaml", "chart-ab.yaml"));
    }

    #[test]
    fn double_star_matches_zero_or_more_segments() {
        assert!(matches("**/*.yaml", "values.yaml"));
        assert!(matches("**/*.yaml", "apps/values.yaml"));
        assert!(matches("**/*.yaml", "a/b/c/values.yaml"));
        assert!(matches("apps/**", "apps/Chart.yaml"));
        assert!(matches("apps/**", "apps/templates/app.yaml"));
        assert!(!matches("apps/**", "apps"));
        assert!(!matches("apps/**", "apps-other/Chart.yaml"));
        assert!(matches("a/**/build.rs", "a/build.rs"));
        assert!(matches("a/**/build.rs", "a/b/c/build.rs"));
        assert!(!matches("a/**/build.rs", "a/b/c/build.txt"));
    }

    #[test]
    fn star_and_question_do_not_cross_segments() {
        assert!(!matches("a/*.yaml", "a/b/c.yaml"));
        assert!(!matches("a/?/c", "a/bc/c"));
        assert!(matches("a/?/c", "a/b/c"));
    }

    #[test]
    fn invalid_patterns_are_rejected() {
        for pattern in [
            "",
            "/absolute",
            "trailing/",
            "a//b",
            "a\\b",
            "../escape",
            "./dot",
            "a/**b/c",
            "a***/b",
            "bad\nline",
        ] {
            assert!(
                PathPattern::parse(pattern).is_err(),
                "expected {pattern:?} to be rejected"
            );
        }
    }

    #[test]
    fn matching_rejects_unnormalized_paths() {
        let pattern = PathPattern::parse("**/*.yaml").expect("valid pattern");
        for path in [
            "",
            "/apps/values.yaml",
            "apps/values.yaml/",
            "apps//values.yaml",
            "apps/./values.yaml",
            "apps/../values.yaml",
            ".",
            "..",
            "apps\\values.yaml",
            "apps/values.yaml\n",
            "apps/values\u{0}.yaml",
        ] {
            assert!(!pattern.matches(path), "expected {path:?} not to match");
        }
        assert!(
            !PathPattern::parse("apps/*")
                .expect("valid pattern")
                .matches("apps/..")
        );
    }
}
