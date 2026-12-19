//! URL construction and response header parsing helpers.

use std::net::IpAddr;

use reqwest::header::{HeaderMap, LINK, RETRY_AFTER};
use url::Url;

use crate::error::{self, RegistryError, Result};

/// Validates a configurable registry base URL.
///
/// Production registries use HTTPS. Plain HTTP is accepted only for loopback
/// hosts so tests can run a local mock server.
pub(crate) fn parse_base_url(input: &str) -> Result<Url> {
    let url = Url::parse(input).map_err(|_| RegistryError::InvalidBaseUrl {
        url: error::sanitize_url(input),
        reason: "not a valid URL".to_owned(),
    })?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid_base(input, "credentials are not allowed"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid_base(
            input,
            "query strings and fragments are not allowed",
        ));
    }
    let Some(host) = url.host_str() else {
        return Err(invalid_base(input, "URL has no host"));
    };
    let scheme = url.scheme();
    let secure = scheme == "https" || (scheme == "http" && is_loopback_host(host));
    if !secure {
        return Err(invalid_base(
            input,
            "base URL must use HTTPS; plain HTTP is only allowed for loopback hosts",
        ));
    }
    if !url.path().is_empty() && url.path() != "/" {
        return Err(invalid_base(input, "base URL must not contain a path"));
    }
    Ok(url)
}

/// Builds an invalid-base-URL error with a sanitized URL.
fn invalid_base(input: &str, reason: &str) -> RegistryError {
    RegistryError::InvalidBaseUrl {
        url: error::sanitize_url(input),
        reason: reason.to_owned(),
    }
}

/// Returns whether `host` names the local loopback interface.
#[must_use]
pub(crate) fn is_loopback_host(host: &str) -> bool {
    let host = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host);
    let address: Option<IpAddr> = host.parse().ok();
    host.eq_ignore_ascii_case("localhost") || address.is_some_and(|address| address.is_loopback())
}

/// Builds a `/v2/<repository>/<suffix>` endpoint URL with optional query pairs.
pub(crate) fn endpoint(
    base: &Url,
    repository: &str,
    suffix: &[&str],
    query: &[(&str, &str)],
) -> Result<Url> {
    let mut url = base.clone();
    {
        let mut path = url
            .path_segments_mut()
            .map_err(|()| RegistryError::InvalidBaseUrl {
                url: error::sanitize_url(base.as_str()),
                reason: "URL cannot be used as a base".to_owned(),
            })?;
        path.clear();
        path.push("v2");
        for component in repository.split('/') {
            path.push(component);
        }
        for component in suffix {
            path.push(component);
        }
    }
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in query {
            pairs.append_pair(key, value);
        }
    }
    Ok(url)
}

/// Parses and resolves a `Link: <...>; rel="next"` header.
///
/// The resolved link must stay on the configured registry origin; otherwise a
/// bearer token could be sent to an attacker-controlled host.
pub(crate) fn next_link(
    headers: &HeaderMap,
    current: &Url,
    base: &Url,
    repository: &str,
) -> Result<Option<Url>> {
    let target = next_link_target(headers).map_err(|reason| RegistryError::PaginationLink {
        repository: repository.to_owned(),
        reason,
    })?;
    let Some(target) = target else {
        return Ok(None);
    };
    let next = current
        .join(&target)
        .map_err(|_| RegistryError::PaginationLink {
            repository: repository.to_owned(),
            reason: "next link target is not a valid URL".to_owned(),
        })?;
    if !next.username().is_empty() || next.password().is_some() || !same_origin(&next, base) {
        return Err(RegistryError::PaginationLink {
            repository: repository.to_owned(),
            reason: format!(
                "next link points to untrusted origin {}",
                next.host_str().unwrap_or("unknown")
            ),
        });
    }
    if next.fragment().is_some() {
        return Err(RegistryError::PaginationLink {
            repository: repository.to_owned(),
            reason: "next link must not contain a fragment".to_owned(),
        });
    }
    Ok(Some(next))
}

/// Extracts the first `rel="next"` target from all Link headers.
fn next_link_target(headers: &HeaderMap) -> std::result::Result<Option<String>, String> {
    let mut next = None;
    for value in headers.get_all(LINK) {
        let text = value
            .to_str()
            .map_err(|_| "Link header is not valid ASCII".to_owned())?;
        let mut rest = text.trim();
        while !rest.is_empty() {
            rest = rest.trim_start_matches(|character: char| {
                character.is_whitespace() || character == ','
            });
            if rest.is_empty() {
                break;
            }
            let Some(after_open) = rest.strip_prefix('<') else {
                return Err("Link entry is missing '<'".to_owned());
            };
            let Some((target, after_close)) = after_open.split_once('>') else {
                return Err("Link entry is missing '>'".to_owned());
            };
            let (params, tail) = split_unquoted_once(after_close, ',');
            if has_next_rel(params)? {
                if target.is_empty() {
                    return Err("next link has an empty target".to_owned());
                }
                if next.is_some() {
                    return Err("response contains multiple next links".to_owned());
                }
                next = Some(target.to_owned());
            }
            rest = tail;
        }
    }
    Ok(next)
}

/// Returns whether a Link parameter list contains `rel="next"`.
fn has_next_rel(params: &str) -> std::result::Result<bool, String> {
    let mut rest = params.trim();
    loop {
        rest = rest.trim_start_matches(';').trim_start();
        if rest.is_empty() {
            break;
        }
        let (parameter, tail) = split_unquoted_once(rest, ';');
        let parameter = parameter.trim();
        if !parameter.is_empty() {
            let Some((key, value)) = parameter.split_once('=') else {
                return Err("Link parameter is missing '='".to_owned());
            };
            if key.trim().eq_ignore_ascii_case("rel")
                && unquote(value)
                    .split_whitespace()
                    .any(|rel| rel.eq_ignore_ascii_case("next"))
            {
                return Ok(true);
            }
        }
        if tail.is_empty() {
            break;
        }
        rest = tail;
    }
    Ok(false)
}

/// Parses a numeric `Retry-After` delay in seconds.
///
/// HTTP-date values are currently ignored and return `None`.
#[must_use]
pub(crate) fn retry_after(headers: &HeaderMap) -> Option<u64> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    let seconds: u64 = value.parse().ok()?;
    Some(seconds)
}

/// Splits `input` at the first `delimiter` outside double quotes.
#[must_use]
pub(crate) fn split_unquoted_once(input: &str, delimiter: char) -> (&str, &str) {
    let mut in_quotes = false;
    let mut escaped = false;
    for (index, character) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            character if character == delimiter && !in_quotes => {
                return (&input[..index], &input[index..]);
            }
            _ => {}
        }
    }
    (input, "")
}

/// Removes surrounding double quotes and unescapes quoted pairs.
#[must_use]
pub(crate) fn unquote(value: &str) -> String {
    let value = value.trim();
    let Some(inner) = value
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
    else {
        return value.to_owned();
    };
    let mut output = String::with_capacity(inner.len());
    let mut characters = inner.chars();
    while let Some(character) = characters.next() {
        if character == '\\' {
            if let Some(next) = characters.next() {
                output.push(next);
            }
        } else {
            output.push(character);
        }
    }
    output
}

/// Returns whether two URLs share a scheme, host and effective port.
#[must_use]
pub(crate) fn same_origin(left: &Url, right: &Url) -> bool {
    left.scheme() == right.scheme()
        && left
            .host_str()
            .zip(right.host_str())
            .is_some_and(|(left_host, right_host)| left_host.eq_ignore_ascii_case(right_host))
        && left.port_or_known_default() == right.port_or_known_default()
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use reqwest::header::{HeaderMap, HeaderValue, LINK};
    use url::Url;

    use crate::error::RegistryError;

    #[test]
    fn builds_encoded_v2_endpoints() -> Result<(), Box<dyn Error>> {
        let base = Url::parse("https://registry.example/")?;
        let url = super::endpoint(
            &base,
            "owner/app",
            &["manifests", "sha256:abc"],
            &[("n", "100")],
        )?;
        assert_eq!(
            url.as_str(),
            "https://registry.example/v2/owner/app/manifests/sha256:abc?n=100"
        );
        let tags = super::endpoint(&base, "library/nginx", &["tags", "list"], &[("n", "100")])?;
        assert_eq!(
            tags.as_str(),
            "https://registry.example/v2/library/nginx/tags/list?n=100"
        );
        Ok(())
    }

    #[test]
    fn validates_base_urls() {
        assert!(
            super::parse_base_url("https://registry.example").is_ok(),
            "an HTTPS origin without a path should be accepted"
        );
        assert!(
            super::parse_base_url("https://registry.example/").is_ok(),
            "an HTTPS origin with a trailing slash should be accepted"
        );
        assert!(
            super::parse_base_url("http://127.0.0.1:5000").is_ok(),
            "plain HTTP on IPv4 loopback should be accepted"
        );
        assert!(
            super::parse_base_url("http://localhost:5000/").is_ok(),
            "plain HTTP on localhost should be accepted"
        );
        assert!(
            super::parse_base_url("http://[::1]:5000").is_ok(),
            "plain HTTP on IPv6 loopback should be accepted"
        );
        for invalid in [
            "http://registry.example",
            "https://user:pass@registry.example",
            "https://registry.example/v2",
            "https://registry.example/?x=1",
            "ftp://registry.example",
        ] {
            assert!(
                matches!(
                    super::parse_base_url(invalid),
                    Err(RegistryError::InvalidBaseUrl { .. })
                ),
                "base URL {invalid:?} must be rejected"
            );
        }
    }

    #[test]
    fn parses_link_headers() -> Result<(), Box<dyn Error>> {
        let base = Url::parse("https://registry.example/")?;
        let current = Url::parse("https://registry.example/v2/owner/app/tags/list?n=100")?;
        let mut headers = HeaderMap::new();
        headers.insert(
            LINK,
            HeaderValue::from_static(
                "<https://registry.example/v2/owner/app/tags/list?n=100&last=b>; rel=\"next\"",
            ),
        );
        let next = super::next_link(&headers, &current, &base, "owner/app")?
            .ok_or("expected next link")?;
        assert_eq!(
            next.as_str(),
            "https://registry.example/v2/owner/app/tags/list?n=100&last=b"
        );

        let mut relative = HeaderMap::new();
        relative.insert(
            LINK,
            HeaderValue::from_static("</v2/owner/app/tags/list?last=c>; rel=next"),
        );
        let next = super::next_link(&relative, &current, &base, "owner/app")?
            .ok_or("expected relative next link")?;
        assert_eq!(
            next.as_str(),
            "https://registry.example/v2/owner/app/tags/list?last=c"
        );
        Ok(())
    }

    #[test]
    fn rejects_foreign_and_malformed_next_links() -> Result<(), Box<dyn Error>> {
        let base = Url::parse("https://registry.example/")?;
        let current = Url::parse("https://registry.example/v2/owner/app/tags/list?n=100")?;
        for value in [
            "<https://evil.example/tags>; rel=\"next\"",
            "<http://registry.example/tags>; rel=\"next\"",
            "<https://user:secret@registry.example/tags>; rel=\"next\"",
            "not-a-link",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(LINK, HeaderValue::from_str(value)?);
            assert!(
                matches!(
                    super::next_link(&headers, &current, &base, "owner/app"),
                    Err(RegistryError::PaginationLink { .. })
                ),
                "Link header {value:?} must be rejected"
            );
        }
        Ok(())
    }

    #[test]
    fn ignores_non_next_links_and_parses_retry_after() -> Result<(), Box<dyn Error>> {
        let base = Url::parse("https://registry.example/")?;
        let current = Url::parse("https://registry.example/v2/owner/app/tags/list")?;
        let mut headers = HeaderMap::new();
        headers.insert(
            LINK,
            HeaderValue::from_static("</v2/owner/app/tags/list?last=a>; rel=\"prev\""),
        );
        assert!(
            super::next_link(&headers, &current, &base, "owner/app")?.is_none(),
            "only rel=next should be followed"
        );
        headers.insert("retry-after", HeaderValue::from_static(" 12 "));
        assert_eq!(super::retry_after(&headers), Some(12));
        headers.insert("retry-after", HeaderValue::from_static("not-a-number"));
        assert_eq!(super::retry_after(&headers), None);
        headers.insert(
            "retry-after",
            HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"),
        );
        assert_eq!(super::retry_after(&headers), None);
        Ok(())
    }

    #[test]
    fn parses_link_parameters_with_quoted_semicolons() -> Result<(), Box<dyn Error>> {
        let base = Url::parse("https://registry.example/")?;
        let current = Url::parse("https://registry.example/v2/owner/app/tags/list?n=100")?;
        for header in [
            "<https://registry.example/v2/owner/app/tags/list?last=b>; title=\"a;b;c\"; rel=\"next\"",
            "<https://registry.example/v2/owner/app/tags/list?last=b>; rel=\"next\"; title=\"a;b;c\"",
            "<https://registry.example/v2/owner/app/tags/list?last=b>; rel=\"prev\"; title=\"x; rel=next\"",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(LINK, HeaderValue::from_str(header)?);
            let next = super::next_link(&headers, &current, &base, "owner/app")?;
            if header.contains("rel=\"prev\"") {
                assert!(
                    next.is_none(),
                    "quoted rel=next must not be treated as a link"
                );
            } else {
                assert_eq!(
                    next.ok_or("expected next link")?.as_str(),
                    "https://registry.example/v2/owner/app/tags/list?last=b"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn checks_origins_and_quotes() -> Result<(), Box<dyn Error>> {
        let left = Url::parse("https://registry.example:443/v2")?;
        let right = Url::parse("https://REGISTRY.example/v2?x=1")?;
        assert!(
            super::same_origin(&left, &right),
            "hosts should compare case-insensitively and ignore the default port"
        );
        let other = Url::parse("https://registry.example:8443/v2")?;
        assert!(
            !super::same_origin(&left, &other),
            "different effective ports should not share an origin"
        );

        assert_eq!(super::unquote("\"next\""), "next");
        assert_eq!(super::unquote("next"), "next");
        assert_eq!(super::unquote("\"a\\\"b\""), "a\"b");
        assert_eq!(
            super::split_unquoted_once("a, \"b,c\"", ','),
            ("a", ", \"b,c\"")
        );
        Ok(())
    }
}
