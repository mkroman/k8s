//! Parsing of registry `WWW-Authenticate` challenges.

use std::collections::BTreeMap;

/// A registry authentication challenge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Challenge {
    /// Bearer token authentication using the Docker registry token protocol.
    Bearer(BearerChallenge),
    /// HTTP Basic authentication.
    Basic,
    /// A challenge with an unsupported authentication scheme.
    Other(String),
}

/// Parameters of a Bearer challenge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BearerChallenge {
    /// The token endpoint URL.
    pub(super) realm: String,
    /// The requested service.
    pub(super) service: Option<String>,
    /// The requested token scopes, space-joined when repeated.
    pub(super) scope: Option<String>,
}

/// Parses all `WWW-Authenticate` header values into their challenges.
///
/// Multiple challenges in one header and multiple header values are supported.
/// Unsupported schemes are returned as [`Challenge::Other`] so callers can
/// still select a supported challenge from another header. Duplicate `scope`
/// parameters are space-joined as required by the registry token protocol.
///
/// # Errors
///
/// Returns a human-readable authentication error when a header is malformed or
/// a Bearer challenge has no realm.
pub(super) fn parse_all<'a>(
    values: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<Challenge>, String> {
    let mut challenges = Vec::new();
    for value in values {
        parse_header(value, &mut challenges)?;
    }
    Ok(challenges)
}

fn parse_header(input: &str, challenges: &mut Vec<Challenge>) -> Result<(), String> {
    let bytes = input.as_bytes();
    let mut index = 0;
    let mut pending: Option<(String, BTreeMap<String, Vec<String>>)> = None;
    while index < bytes.len() {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b',') {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let token_start = index;
        while index < bytes.len()
            && !bytes[index].is_ascii_whitespace()
            && !matches!(bytes[index], b'=' | b',')
        {
            index += 1;
        }
        if index == token_start {
            return Err("malformed registry authentication challenge".to_owned());
        }
        let token = input[token_start..index].to_owned();
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b'=' {
            let Some((_, params)) = pending.as_mut() else {
                return Err("registry authentication parameter has no challenge scheme".to_owned());
            };
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            let value = parse_value(input, &mut index)?;
            params
                .entry(token.to_ascii_lowercase())
                .or_default()
                .push(value);
        } else {
            if let Some((scheme, params)) = pending.take() {
                build_challenge(&scheme, params, challenges)?;
            }
            pending = Some((token, BTreeMap::new()));
        }
    }
    if let Some((scheme, params)) = pending {
        build_challenge(&scheme, params, challenges)?;
    }
    Ok(())
}

fn parse_value(input: &str, index: &mut usize) -> Result<String, String> {
    let bytes = input.as_bytes();
    if *index >= bytes.len() {
        return Err("registry authentication parameter has no value".to_owned());
    }
    if bytes[*index] == b'"' {
        *index += 1;
        let mut value = String::new();
        let mut closed = false;
        while *index < bytes.len() {
            match bytes[*index] {
                b'\\' if *index + 1 < bytes.len() => {
                    *index += 1;
                    let character = input[*index..]
                        .chars()
                        .next()
                        .ok_or_else(|| "malformed registry authentication challenge".to_owned())?;
                    value.push(character);
                    *index += character.len_utf8();
                }
                b'"' => {
                    *index += 1;
                    closed = true;
                    break;
                }
                _ => {
                    let character = input[*index..]
                        .chars()
                        .next()
                        .ok_or_else(|| "malformed registry authentication challenge".to_owned())?;
                    value.push(character);
                    *index += character.len_utf8();
                }
            }
        }
        if !closed {
            return Err(
                "unterminated quoted value in registry authentication challenge".to_owned(),
            );
        }
        Ok(value)
    } else {
        let start = *index;
        while *index < bytes.len() && bytes[*index] != b',' && !bytes[*index].is_ascii_whitespace()
        {
            *index += 1;
        }
        if *index == start {
            return Err("registry authentication parameter has no value".to_owned());
        }
        Ok(input[start..*index].to_owned())
    }
}

fn build_challenge(
    scheme: &str,
    mut params: BTreeMap<String, Vec<String>>,
    challenges: &mut Vec<Challenge>,
) -> Result<(), String> {
    match scheme.to_ascii_lowercase().as_str() {
        "basic" => challenges.push(Challenge::Basic),
        "bearer" => {
            let realm = params
                .remove("realm")
                .and_then(|values| values.into_iter().rev().find(|value| !value.is_empty()))
                .ok_or_else(|| "registry Bearer challenge has no realm".to_owned())?;
            let service = params
                .remove("service")
                .and_then(|values| values.into_iter().rev().find(|value| !value.is_empty()));
            let scopes = params.remove("scope").unwrap_or_default();
            let scope = scopes
                .into_iter()
                .filter(|scope| !scope.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let scope = (!scope.is_empty()).then_some(scope);
            challenges.push(Challenge::Bearer(BearerChallenge {
                realm,
                service,
                scope,
            }));
        }
        _ => challenges.push(Challenge::Other(scheme.to_owned())),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bearer_challenges_with_quoted_parameters() {
        let challenges = parse_all([
            r#"Bearer realm="https://auth.example.com/token",service="registry.example.com",scope="repository:library/demo:pull""#,
        ])
        .expect("challenges");
        assert_eq!(
            challenges,
            vec![Challenge::Bearer(BearerChallenge {
                realm: "https://auth.example.com/token".to_owned(),
                service: Some("registry.example.com".to_owned()),
                scope: Some("repository:library/demo:pull".to_owned()),
            })]
        );
    }

    #[test]
    fn parses_case_insensitively_bws_and_token_values() {
        let challenges =
            parse_all(["bearer realm = https://auth.example.com/token,service = registry"])
                .expect("challenges");
        assert_eq!(
            challenges,
            vec![Challenge::Bearer(BearerChallenge {
                realm: "https://auth.example.com/token".to_owned(),
                service: Some("registry".to_owned()),
                scope: None,
            })]
        );
        assert_eq!(
            parse_all(["Basic realm=\"registry\""]).expect("basic"),
            vec![Challenge::Basic]
        );
    }

    #[test]
    fn joins_duplicate_scopes_and_parses_multiple_challenges_and_headers() {
        let challenges = parse_all([
            "Negotiate, Basic realm=\"registry\"",
            "Bearer realm=\"https://auth.example.com/token\",scope=\"repository:library/a:pull\", service=\"registry\", scope=\"repository:library/b:pull\"",
        ])
        .expect("challenges");
        assert_eq!(
            challenges,
            vec![
                Challenge::Other("Negotiate".to_owned()),
                Challenge::Basic,
                Challenge::Bearer(BearerChallenge {
                    realm: "https://auth.example.com/token".to_owned(),
                    service: Some("registry".to_owned()),
                    scope: Some("repository:library/a:pull repository:library/b:pull".to_owned()),
                }),
            ]
        );
    }

    #[test]
    fn parses_quoted_commas_and_escapes() {
        let challenges = parse_all([
            "Bearer realm=\"https://auth.example.com/token\",service=\"regist\\\"ry\",scope=\"repository:a,b:pull\"",
        ])
        .expect("challenges");
        assert_eq!(
            challenges,
            vec![Challenge::Bearer(BearerChallenge {
                realm: "https://auth.example.com/token".to_owned(),
                service: Some("regist\"ry".to_owned()),
                scope: Some("repository:a,b:pull".to_owned()),
            })]
        );
    }

    #[test]
    fn rejects_malformed_challenges() {
        assert!(parse_all(["Bearer service=\"registry\""]).is_err());
        assert!(parse_all(["Bearer realm=\"unterminated"]).is_err());
        assert!(parse_all(["Bearer realm="]).is_err());
        assert!(parse_all(["=value"]).is_err());
    }
}
