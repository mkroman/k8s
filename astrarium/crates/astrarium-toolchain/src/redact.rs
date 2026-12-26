//! Credential redaction for diagnostics and command logs.
//!
//! Command output and diagnostics share one redaction policy: a key that
//! contains a credential word, or `KEY` as a whole token, is replaced with
//! `<redacted>`. URLs with user information, queries or fragments lose those
//! parts while keeping the host and path readable. Kubeconfig arguments use the
//! `<kubeconfig>` placeholder.
//!
//! The module is public so that diagnostics in `astrarium-runtime` and
//! [`crate::command::CommandSpec::display_command`] apply the same rules.

use url::Url;

/// Scheme prefixes recognized when redacting URLs embedded in text.
const URL_SCHEMES: [&str; 3] = ["http://", "https://", "oci://"];

/// Redacts credential-shaped key/value pairs, bearer tokens and URL
/// credentials.
///
/// The input is processed line by line so a log keeps its shape. A line is
/// truncated after a credential separator and the rest replaced with
/// `<redacted>`. URLs keep their host and path but lose user information,
/// query parameters and fragments.
#[must_use]
pub fn text(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for (index, line) in value.lines().enumerate() {
        if index > 0 {
            output.push('\n');
        }
        output.push_str(&redact_line(line));
    }
    if value.ends_with('\n') {
        output.push('\n');
    }
    output
}

/// Redacts an argument that looks like a credential or a kubeconfig path.
#[must_use]
pub fn argument(argument: &str) -> String {
    if is_kubeconfig(argument) {
        "<kubeconfig>".to_owned()
    } else if let Some(redacted) = redact_url(argument) {
        redacted
    } else {
        let redacted = redact_urls_in_line(argument);
        if redacted != argument {
            if key_is_sensitive(&redacted) {
                "<redacted>".to_owned()
            } else {
                redacted
            }
        } else if key_is_sensitive(argument) {
            "<redacted>".to_owned()
        } else {
            argument.to_owned()
        }
    }
}

/// Removes user information, query and fragment from a URL argument.
///
/// Returns `None` when the argument is not a URL or contains no sensitive URL
/// parts, so callers can keep the original text unchanged.
fn redact_url(candidate: &str) -> Option<String> {
    let url = Url::parse(candidate).ok()?;
    if !URL_SCHEMES
        .iter()
        .any(|scheme| url.scheme() == scheme.trim_end_matches("://"))
    {
        return None;
    }
    url.host_str()?;
    let has_sensitive_parts = !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some();
    if !has_sensitive_parts {
        return None;
    }
    let mut redacted = url;
    let _ = redacted.set_username("");
    let _ = redacted.set_password(None);
    redacted.set_query(None);
    redacted.set_fragment(None);
    Some(redacted.to_string())
}

fn redact_urls_in_line(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let mut output = String::with_capacity(line.len());
    let mut cursor = 0;
    while cursor < line.len() {
        let next = URL_SCHEMES
            .iter()
            .filter_map(|scheme| lower[cursor..].find(scheme).map(|offset| cursor + offset))
            .min();
        let Some(start) = next else {
            output.push_str(&line[cursor..]);
            break;
        };
        output.push_str(&line[cursor..start]);
        let rest = &line[start..];
        let end = rest
            .char_indices()
            .find(|(index, character)| {
                *index > 0
                    && (character.is_whitespace()
                        || matches!(character, '"' | '\'' | '`' | '<' | '>'))
            })
            .map_or(rest.len(), |(index, _)| index);
        let mut candidate_end = end;
        while candidate_end > 0
            && rest[..candidate_end]
                .chars()
                .next_back()
                .is_some_and(|character| {
                    matches!(
                        character,
                        '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}'
                    )
                })
        {
            candidate_end -= rest[..candidate_end]
                .chars()
                .next_back()
                .map_or(0, char::len_utf8);
        }
        let candidate = &rest[..candidate_end];
        if let Some(redacted) = redact_url(candidate) {
            output.push_str(&redacted);
        } else {
            output.push_str(candidate);
        }
        cursor = start + candidate_end;
    }
    output
}

/// Returns true when an argument names a kubeconfig path.
#[must_use]
pub fn is_kubeconfig(argument: &str) -> bool {
    find_ignore_case(argument, "kubeconfig").is_some()
}

/// Returns true when a key names a credential.
#[must_use]
pub fn key_is_sensitive(key: &str) -> bool {
    const WORDS: &[&str] = &[
        "PASSWORD",
        "PASSWD",
        "TOKEN",
        "SECRET",
        "AUTHORIZATION",
        "PRIVATE_KEY",
        "PRIVATE-KEY",
        "API_KEY",
        "APIKEY",
        "API-KEY",
        "ACCESS_KEY",
        "CERTIFICATE-AUTHORITY-DATA",
        "CLIENT-CERTIFICATE-DATA",
        "CLIENT-KEY-DATA",
        "KUBECONFIG",
    ];

    let upper = key.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return false;
    }
    if WORDS.iter().any(|word| upper.contains(word)) {
        return true;
    }
    // Match KEY only as a whole token so MONKEY and KEYBOARD stay readable.
    upper
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(|token| token == "KEY")
}

fn redact_line(line: &str) -> String {
    if line.trim().is_empty() {
        return line.to_owned();
    }

    if let Some(index) = find_ignore_case(line, "bearer ") {
        return format!("{}<redacted>", &line[..index + 7]);
    }

    let line = redact_urls_in_line(line);
    for (index, character) in line.char_indices() {
        if character != '=' && character != ':' {
            continue;
        }
        let key = last_key_token(&line[..index]);
        if key_is_sensitive(&key) {
            return format!("{}<redacted>", &line[..=index]);
        }
    }

    if key_is_sensitive(line.trim()) {
        return "<redacted>".to_owned();
    }

    line
}

fn find_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    haystack.to_ascii_lowercase().find(needle)
}

fn last_key_token(prefix: &str) -> String {
    prefix
        .split_whitespace()
        .next_back()
        .unwrap_or_default()
        .trim_matches(|character: char| {
            !character.is_ascii_alphanumeric() && character != '_' && character != '-'
        })
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_common_credentials() {
        let input = "PASSWORD=hunter2\napiToken=abc\nauthorization: Bearer abcdef\nplain=value\nSSH_KEY=xyz\nmonkey=banana";
        let output = text(input);
        assert!(!output.contains("hunter2"));
        assert!(!output.contains("abcdef"));
        assert!(!output.contains("xyz"));
        assert!(!output.contains("abc\n"));
        assert!(output.contains("plain=value"));
        assert!(output.contains("monkey=banana"));
    }

    #[test]
    fn redacts_kubeconfig_fields() {
        let input = "\
certificate-authority-data: Y2VydA==
client-key-data: c2VjcmV0
server: https://127.0.0.1:6443
";
        let output = text(input);
        assert!(!output.contains("Y2VydA=="));
        assert!(!output.contains("c2VjcmV0"));
        assert!(output.contains("server: https://127.0.0.1:6443"));
    }

    #[test]
    fn sensitive_keys_match_words_and_the_key_token_only() {
        for key in [
            "PASSWORD",
            "db_passwd",
            "API_TOKEN",
            "client-secret",
            "authorization",
            "private-key",
            "API_KEY",
            "apikey",
            "api-key",
            "access-key",
            "certificate-authority-data",
            "client-certificate-data",
            "client-key-data",
            "KUBECONFIG",
            "SSH_KEY",
        ] {
            assert!(key_is_sensitive(key), "{key} should be sensitive");
        }
        for key in ["", "plain", "monkey", "keyboard", "LOG_LEVEL"] {
            assert!(!key_is_sensitive(key), "{key} should not be sensitive");
        }
    }

    #[test]
    fn redacts_command_arguments() {
        assert_eq!(argument("--password"), "<redacted>");
        assert_eq!(argument("apiToken=abc"), "<redacted>");
        assert_eq!(argument("--kubeconfig"), "<kubeconfig>");
        assert_eq!(argument("/tmp/config"), "/tmp/config");
        assert_eq!(argument("monkey=banana"), "monkey=banana");
        assert_eq!(
            argument("https://ci:hunter2@charts.example.test/team/charts"),
            "https://charts.example.test/team/charts"
        );
        assert_eq!(
            argument("https://charts.example.test/charts?token=abc#frag"),
            "https://charts.example.test/charts"
        );
        assert_eq!(
            argument("https://charts.example.test/charts"),
            "https://charts.example.test/charts"
        );
        assert_eq!(
            argument("oci://user:pass@registry.example.test/charts"),
            "oci://registry.example.test/charts"
        );
    }

    #[test]
    fn redacts_urls_embedded_in_text() {
        let input = "\
error: looks like \"https://ci:hunter2@charts.example.test/team/charts\" is not a valid chart repository
warning: mirror https://user:pass@mirror.example.test/v2/docker.io?token=abc#frag failed
server: https://127.0.0.1:6443
";
        let output = text(input);
        assert!(!output.contains("ci:"), "{output}");
        assert!(!output.contains("hunter2"), "{output}");
        assert!(!output.contains("user:pass"), "{output}");
        assert!(!output.contains("token=abc"), "{output}");
        assert!(!output.contains("frag"), "{output}");
        assert!(
            output.contains("\"https://charts.example.test/team/charts\""),
            "{output}"
        );
        assert!(
            output.contains("https://mirror.example.test/v2/docker.io"),
            "{output}"
        );
        assert!(output.contains("https://127.0.0.1:6443"), "{output}");
    }

    #[test]
    fn url_passwords_are_redacted_before_keyword_scanning() {
        let output = text("failed https://user:hunter2@host.example.test/charts?token=abc");
        assert!(!output.contains("hunter2"), "{output}");
        assert!(!output.contains("token=abc"), "{output}");
    }
}
