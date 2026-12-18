//! Bearer authentication challenge parsing and token endpoint construction.

use std::collections::HashMap;

use reqwest::header::{HeaderMap, WWW_AUTHENTICATE};
use url::Url;

use crate::error::{RegistryError, Result};
use crate::http;

/// A parsed `Bearer` authentication challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BearerChallenge {
    /// Token endpoint URL from the `realm` parameter.
    pub realm: String,
    /// Optional `service` parameter sent to the token endpoint.
    pub service: Option<String>,
    /// Optional `scope` parameter requested by the registry.
    pub scope: Option<String>,
}

/// Finds and parses the first `Bearer` challenge in `WWW-Authenticate` headers.
pub(crate) fn bearer_challenge(headers: &HeaderMap, repository: &str) -> Result<BearerChallenge> {
    let mut problem: Option<String> = None;
    for value in headers.get_all(WWW_AUTHENTICATE) {
        let Ok(text) = value.to_str() else {
            problem = Some("WWW-Authenticate header is not valid UTF-8".to_owned());
            continue;
        };
        match parse_bearer(text) {
            Ok(Some(challenge)) => return Ok(challenge),
            Ok(None) => {}
            Err(reason) => problem = Some(reason),
        }
    }
    Err(RegistryError::AuthChallenge {
        repository: repository.to_owned(),
        reason: problem.unwrap_or_else(|| "response did not include a Bearer challenge".to_owned()),
    })
}

/// Parses one header value, returning the first valid `Bearer` challenge.
///
/// A single header may carry multiple comma-separated challenges (for example
/// `Basic realm="registry", Bearer realm="..."`). Parameters are parsed only
/// until the next scheme token is encountered.
fn parse_bearer(value: &str) -> std::result::Result<Option<BearerChallenge>, String> {
    let mut cursor = Cursor::new(value);
    let mut pending_scheme: Option<String> = None;
    let mut problem: Option<String> = None;
    loop {
        let scheme = if let Some(scheme) = pending_scheme.take() {
            scheme
        } else {
            cursor.skip_separators();
            if cursor.is_end() {
                break;
            }
            let scheme = cursor.read_token();
            if scheme.is_empty() {
                problem.get_or_insert_with(|| "malformed WWW-Authenticate challenge".to_owned());
                cursor.skip_until_comma();
                continue;
            }
            scheme
        };
        let is_bearer = scheme.eq_ignore_ascii_case("bearer");
        let mut params = HashMap::new();
        let mut malformed: Option<String> = None;
        loop {
            cursor.skip_whitespace();
            if cursor.is_end() {
                break;
            }
            if cursor.peek() == Some(b',') {
                cursor.position += 1;
                cursor.skip_whitespace();
                if cursor.is_end() {
                    break;
                }
            }
            let token = cursor.read_token();
            if token.is_empty() {
                malformed = Some("malformed Bearer challenge parameter".to_owned());
                cursor.skip_until_comma();
                continue;
            }
            cursor.skip_whitespace();
            if cursor.peek() == Some(b'=') {
                cursor.position += 1;
                cursor.skip_whitespace();
                match cursor.read_value() {
                    Ok(value) => {
                        if is_bearer {
                            params.insert(token.to_ascii_lowercase(), value);
                        }
                    }
                    Err(reason) => {
                        malformed = Some(reason);
                        cursor.skip_until_comma();
                    }
                }
            } else {
                pending_scheme = Some(token);
                break;
            }
        }
        if !is_bearer {
            continue;
        }
        if let Some(reason) = malformed {
            problem = Some(reason);
            continue;
        }
        let Some(realm) = params
            .remove("realm")
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
        else {
            problem = Some("Bearer challenge is missing realm".to_owned());
            continue;
        };
        let service = params
            .remove("service")
            .filter(|value| !value.trim().is_empty());
        let scope = params
            .remove("scope")
            .filter(|value| !value.trim().is_empty());
        return Ok(Some(BearerChallenge {
            realm,
            service,
            scope,
        }));
    }
    problem.map_or(Ok(None), Err)
}

/// Byte cursor for parsing an authentication header while respecting quotes.
struct Cursor<'a> {
    input: &'a str,
    position: usize,
}

impl<'a> Cursor<'a> {
    #[must_use]
    const fn new(input: &'a str) -> Self {
        Self { input, position: 0 }
    }

    #[must_use]
    const fn is_end(&self) -> bool {
        self.position >= self.input.len()
    }

    #[must_use]
    fn peek(&self) -> Option<u8> {
        self.input.as_bytes().get(self.position).copied()
    }

    fn skip_whitespace(&mut self) {
        while self.peek().is_some_and(|byte| byte.is_ascii_whitespace()) {
            self.position += 1;
        }
    }

    fn skip_separators(&mut self) {
        while let Some(byte) = self.peek() {
            if byte.is_ascii_whitespace() || byte == b',' {
                self.position += 1;
            } else {
                break;
            }
        }
    }

    fn skip_until_comma(&mut self) {
        while let Some(byte) = self.peek() {
            if byte == b',' {
                break;
            }
            self.skip_char();
        }
    }

    fn skip_char(&mut self) {
        if let Some(character) = self.input[self.position..].chars().next() {
            self.position += character.len_utf8();
        }
    }

    #[must_use]
    fn read_token(&mut self) -> String {
        let start = self.position;
        while self.peek().is_some_and(is_token_byte) {
            self.position += 1;
        }
        self.input[start..self.position].to_owned()
    }

    fn read_value(&mut self) -> std::result::Result<String, String> {
        if self.peek() == Some(b'"') {
            self.position += 1;
            let mut value = String::new();
            let mut escaped = false;
            while let Some(character) = self.input[self.position..].chars().next() {
                self.position += character.len_utf8();
                if escaped {
                    value.push(character);
                    escaped = false;
                } else if character == '\\' {
                    escaped = true;
                } else if character == '"' {
                    return Ok(value);
                } else {
                    value.push(character);
                }
            }
            return Err("unterminated quoted Bearer challenge parameter".to_owned());
        }
        let start = self.position;
        while let Some(byte) = self.peek() {
            if byte == b',' || byte.is_ascii_whitespace() {
                break;
            }
            self.skip_char();
        }
        if self.position == start {
            return Err("Bearer challenge parameter is missing a value".to_owned());
        }
        Ok(self.input[start..self.position].to_owned())
    }
}

/// Returns whether `byte` is an RFC token character.
#[must_use]
const fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Builds a token endpoint URL, appending `service` and `scope` parameters.
///
/// The realm must use HTTPS, or plain HTTP on a loopback host for local test
/// servers, and must not embed credentials or a fragment.
///
/// Challenge realms are trusted as provided by the registry; only configure
/// the client for registries you trust.
pub(crate) fn token_url(repository: &str, challenge: &BearerChallenge, scope: &str) -> Result<Url> {
    let mut url = Url::parse(&challenge.realm).map_err(|_| RegistryError::AuthChallenge {
        repository: repository.to_owned(),
        reason: "Bearer realm is not a valid URL".to_owned(),
    })?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(RegistryError::AuthChallenge {
            repository: repository.to_owned(),
            reason: "Bearer realm must not contain credentials".to_owned(),
        });
    }
    if url.fragment().is_some() {
        return Err(RegistryError::AuthChallenge {
            repository: repository.to_owned(),
            reason: "Bearer realm must not contain a fragment".to_owned(),
        });
    }
    let Some(host) = url.host_str() else {
        return Err(RegistryError::AuthChallenge {
            repository: repository.to_owned(),
            reason: "Bearer realm has no host".to_owned(),
        });
    };
    let secure =
        url.scheme() == "https" || (url.scheme() == "http" && http::is_loopback_host(host));
    if !secure {
        return Err(RegistryError::AuthChallenge {
            repository: repository.to_owned(),
            reason: "Bearer realm must use HTTPS".to_owned(),
        });
    }
    {
        let mut query = url.query_pairs_mut();
        if let Some(service) = challenge.service.as_deref() {
            query.append_pair("service", service);
        }
        query.append_pair("scope", scope);
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use reqwest::header::{HeaderMap, HeaderValue, WWW_AUTHENTICATE};

    use super::BearerChallenge;
    use crate::error::RegistryError;

    #[test]
    fn parses_quoted_and_unquoted_bearer_challenges() -> Result<(), Box<dyn Error>> {
        let mut headers = HeaderMap::new();
        headers.insert(
            WWW_AUTHENTICATE,
            HeaderValue::from_static(
                "Bearer realm=\"https://auth.example/token\",service=\"registry.example\",scope=\"repository:owner/app:pull\"",
            ),
        );
        let challenge = super::bearer_challenge(&headers, "owner/app")?;
        assert_eq!(challenge.realm, "https://auth.example/token");
        assert_eq!(challenge.service.as_deref(), Some("registry.example"));
        assert_eq!(
            challenge.scope.as_deref(),
            Some("repository:owner/app:pull")
        );

        let mut unquoted = HeaderMap::new();
        unquoted.insert(
            WWW_AUTHENTICATE,
            HeaderValue::from_static("bearer realm=https://auth.example/token"),
        );
        let challenge = super::bearer_challenge(&unquoted, "owner/app")?;
        assert_eq!(challenge.realm, "https://auth.example/token");
        assert_eq!(challenge.service, None);
        assert_eq!(challenge.scope, None);
        Ok(())
    }

    #[test]
    fn parses_combined_and_compact_bearer_challenges() -> Result<(), Box<dyn Error>> {
        for header in [
            "Basic realm=\"Registry\", Bearer realm=\"https://auth.example/token\",service=\"registry.example\",scope=\"repository:owner/app:pull\"",
            "Basic realm=\"Registry\",Bearer realm=\"https://auth.example/token\",service=\"registry.example\",scope=\"repository:owner/app:pull\"",
            "Bearer,realm=\"https://auth.example/token\",service=\"registry.example\",scope=\"repository:owner/app:pull\"",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(WWW_AUTHENTICATE, HeaderValue::from_str(header)?);
            let challenge = super::bearer_challenge(&headers, "owner/app")?;
            assert_eq!(challenge.realm, "https://auth.example/token", "{header}");
            assert_eq!(
                challenge.service.as_deref(),
                Some("registry.example"),
                "{header}"
            );
            assert_eq!(
                challenge.scope.as_deref(),
                Some("repository:owner/app:pull"),
                "{header}"
            );
        }

        let mut skipped_malformed = HeaderMap::new();
        skipped_malformed.insert(
            WWW_AUTHENTICATE,
            HeaderValue::from_static(
                "Bearer service=\"registry.example\", Bearer realm=\"https://auth.example/token\"",
            ),
        );
        let challenge = super::bearer_challenge(&skipped_malformed, "owner/app")?;
        assert_eq!(challenge.realm, "https://auth.example/token");
        Ok(())
    }

    #[test]
    fn rejects_missing_or_malformed_bearer_challenges() {
        for value in [
            "Bearer service=\"registry.example\"",
            "Bearer",
            "Basic realm=\"registry\"",
            "Bearer realm=\"https://auth.example/unterminated",
            "Bearer realm=",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(
                WWW_AUTHENTICATE,
                HeaderValue::from_str(value).expect("header"),
            );
            assert!(
                matches!(
                    super::bearer_challenge(&headers, "owner/app"),
                    Err(RegistryError::AuthChallenge { .. })
                ),
                "header {value:?} must be rejected"
            );
        }
    }

    #[test]
    fn builds_token_urls_and_rejects_insecure_realms() -> Result<(), Box<dyn Error>> {
        let challenge = BearerChallenge {
            realm: "https://auth.example/token".to_owned(),
            service: Some("registry.example".to_owned()),
            scope: None,
        };
        let url = super::token_url("owner/app", &challenge, "repository:owner/app:pull")?;
        assert_eq!(url.host_str(), Some("auth.example"));
        assert_eq!(url.path(), "/token");
        let query: Vec<(String, String)> = url
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        assert_eq!(
            query,
            vec![
                ("service".to_owned(), "registry.example".to_owned()),
                ("scope".to_owned(), "repository:owner/app:pull".to_owned()),
            ]
        );

        for realm in [
            "http://auth.example/token",
            "https://user:secret@auth.example/token",
            "https://auth.example/token#frag",
            "not a url",
        ] {
            let challenge = BearerChallenge {
                realm: realm.to_owned(),
                service: None,
                scope: None,
            };
            assert!(
                matches!(
                    super::token_url("owner/app", &challenge, "repository:owner/app:pull"),
                    Err(RegistryError::AuthChallenge { .. })
                ),
                "realm {realm:?} must be rejected"
            );
        }

        let loopback = BearerChallenge {
            realm: "http://127.0.0.1:5000/token".to_owned(),
            service: None,
            scope: None,
        };
        assert!(
            super::token_url("owner/app", &loopback, "repository:owner/app:pull").is_ok(),
            "a plain HTTP loopback realm should be accepted"
        );
        Ok(())
    }
}
