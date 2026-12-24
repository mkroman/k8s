//! Parsing of registry `WWW-Authenticate` challenges.

use std::collections::BTreeMap;

/// A registry authentication challenge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Challenge {
    /// Bearer token authentication using the Docker registry token protocol.
    Bearer(BearerChallenge),
    /// HTTP Basic authentication.
    Basic,
}

/// Parameters of a Bearer challenge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BearerChallenge {
    /// The token endpoint URL.
    pub(super) realm: String,
    /// The requested service.
    pub(super) service: Option<String>,
    /// The requested token scope.
    pub(super) scope: Option<String>,
}

/// Parses a `WWW-Authenticate` header value.
///
/// # Errors
///
/// Returns a human-readable authentication error when the header is malformed
/// or uses an unsupported scheme.
pub(super) fn parse(header: &str) -> Result<Challenge, String> {
    let trimmed = header.trim();
    let (scheme, parameters) = trimmed
        .split_once(char::is_whitespace)
        .map_or((trimmed, ""), |(scheme, rest)| (scheme, rest.trim()));
    match scheme.to_ascii_lowercase().as_str() {
        "basic" => Ok(Challenge::Basic),
        "bearer" => parse_bearer(parameters).map(Challenge::Bearer),
        other => Err(format!(
            "unsupported registry authentication scheme {other:?}"
        )),
    }
}

fn parse_bearer(parameters: &str) -> Result<BearerChallenge, String> {
    let mut pairs = BTreeMap::new();
    let bytes = parameters.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b',') {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let key_start = index;
        while index < bytes.len() && bytes[index] != b'=' && !bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index == key_start || index >= bytes.len() || bytes[index] != b'=' {
            return Err("malformed registry Bearer challenge parameter".to_owned());
        }
        let key = parameters[key_start..index].to_ascii_lowercase();
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() {
            return Err(format!(
                "registry Bearer challenge parameter {key:?} has no value"
            ));
        }
        let value = if bytes[index] == b'"' {
            index += 1;
            let mut value = String::new();
            let mut closed = false;
            while index < bytes.len() {
                match bytes[index] {
                    b'\\' if index + 1 < bytes.len() => {
                        index += 1;
                        let character = parameters[index..]
                            .chars()
                            .next()
                            .ok_or_else(|| "malformed registry Bearer challenge".to_owned())?;
                        value.push(character);
                        index += character.len_utf8();
                    }
                    b'"' => {
                        index += 1;
                        closed = true;
                        break;
                    }
                    _ => {
                        let character = parameters[index..]
                            .chars()
                            .next()
                            .ok_or_else(|| "malformed registry Bearer challenge".to_owned())?;
                        value.push(character);
                        index += character.len_utf8();
                    }
                }
            }
            if !closed {
                return Err("unterminated quoted value in registry Bearer challenge".to_owned());
            }
            value
        } else {
            let value_start = index;
            while index < bytes.len() && bytes[index] != b',' && !bytes[index].is_ascii_whitespace()
            {
                index += 1;
            }
            parameters[value_start..index].to_owned()
        };
        if key.is_empty() {
            return Err("empty registry Bearer challenge parameter".to_owned());
        }
        pairs.insert(key, value);
    }

    let realm = pairs
        .remove("realm")
        .filter(|realm| !realm.is_empty())
        .ok_or_else(|| "registry Bearer challenge has no realm".to_owned())?;
    Ok(BearerChallenge {
        realm,
        service: pairs.remove("service").filter(|value| !value.is_empty()),
        scope: pairs.remove("scope").filter(|value| !value.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bearer_challenges_with_quoted_parameters() {
        let challenge = parse(
            r#"Bearer realm="https://auth.example.com/token",service="registry.example.com",scope="repository:library/demo:pull""#,
        )
        .expect("challenge");
        assert_eq!(
            challenge,
            Challenge::Bearer(BearerChallenge {
                realm: "https://auth.example.com/token".to_owned(),
                service: Some("registry.example.com".to_owned()),
                scope: Some("repository:library/demo:pull".to_owned()),
            })
        );
    }

    #[test]
    fn parses_case_insensitively_and_accepts_token_values() {
        let challenge = parse("bearer realm=https://auth.example.com/token,service=registry")
            .expect("challenge");
        assert_eq!(
            challenge,
            Challenge::Bearer(BearerChallenge {
                realm: "https://auth.example.com/token".to_owned(),
                service: Some("registry".to_owned()),
                scope: None,
            })
        );
        assert_eq!(
            parse("Basic realm=\"registry\"").expect("basic"),
            Challenge::Basic
        );
    }

    #[test]
    fn rejects_malformed_and_unsupported_challenges() {
        assert!(parse("Bearer service=\"registry\"").is_err());
        assert!(parse("Bearer realm=\"unterminated").is_err());
        assert!(parse("Digest realm=\"x\"").is_err());
        assert!(parse("Bearer realm=").is_err());
    }
}
