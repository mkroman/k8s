//! Shared scalar validation rules.

/// Returns whether a scalar contains a template or expression.
///
/// This rejects shell-like `${...}` expressions, GitHub Actions `${{ ... }}`
/// expressions, and Helm `{{ ... }}` templates. Adapters never guess at or
/// partially edit templated values.
#[must_use]
pub(crate) fn contains_expression(value: &str) -> bool {
    value.contains("${") || value.contains("{{")
}

/// Returns whether a managed workflow environment variable name matches
/// `^[A-Za-z_][A-Za-z0-9_]*$`, matching the core dependency-lock grammar.
#[must_use]
pub(crate) fn valid_env_name(value: &str) -> bool {
    let mut characters = value.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// Returns whether a character is a control or Unicode line/paragraph
/// separator that cannot appear in a single-line scalar.
#[must_use]
pub(crate) const fn is_control_or_line_break(character: char) -> bool {
    character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')
}

/// Returns whether a value is a non-empty single-line token without
/// surrounding whitespace, whitespace or Unicode line/paragraph separators
/// (`U+2028`/`U+2029`), or control characters.
///
/// Printable non-ASCII characters are allowed because YAML and OCI strings
/// are UTF-8; the function only rejects characters that cannot appear in a
/// single line token accepted by the adapters.
#[must_use]
pub(crate) fn is_single_line_token(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().all(|character| {
            !character.is_whitespace()
                && !character.is_control()
                && !matches!(character, '\u{2028}' | '\u{2029}')
        })
}

#[cfg(test)]
mod tests {
    #[test]
    fn accepts_single_line_tokens_and_rejects_whitespace_separators_and_controls() {
        assert!(super::is_single_line_token("ghcr.io/org/app:v1.2.3"));
        assert!(super::is_single_line_token("caf\u{e9}:v1"));
        assert!(!super::is_single_line_token(""));
        assert!(!super::is_single_line_token(" "));
        assert!(!super::is_single_line_token("a b"));
        assert!(!super::is_single_line_token("line\u{2028}separator"));
        assert!(!super::is_single_line_token("paragraph\u{2029}separator"));
        assert!(!super::is_single_line_token("line\nbreak"));
        assert!(!super::is_single_line_token("control\u{0007}character"));
    }

    #[test]
    fn validates_workflow_env_names() {
        for valid in ["IMAGE", "CURL_IMAGE", "_X", "lower_1"] {
            assert!(super::valid_env_name(valid), "{valid}");
        }
        for invalid in ["", "1IMAGE", "CURL-IMAGE", "BAD IMAGE", "IMAGE\n"] {
            assert!(!super::valid_env_name(invalid), "{invalid}");
        }
    }
}
