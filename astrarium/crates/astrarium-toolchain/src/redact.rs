//! Credential redaction for diagnostics and command logs.
//!
//! Command output and diagnostics share one redaction policy: a key that
//! contains a credential word, or `KEY` as a whole token, is replaced with
//! `<redacted>`. Kubeconfig arguments use the `<kubeconfig>` placeholder.
//!
//! The module is public so that diagnostics in `astrarium-runtime` and
//! [`crate::command::CommandSpec::display_command`] apply the same rules.

/// Redacts credential-shaped key/value pairs and bearer tokens.
///
/// The input is processed line by line so a log keeps its shape. A line is
/// truncated after the credential separator and the rest replaced with
/// `<redacted>`.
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
    } else if key_is_sensitive(argument) {
        "<redacted>".to_owned()
    } else {
        argument.to_owned()
    }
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

    line.to_owned()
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
    }
}
