//! Release asset downloads with manually validated, bounded redirects.

use reqwest::header::LOCATION;
use reqwest::{Method, Response};
use revendor_core::RepositoryId;
use url::Url;

use crate::client::Client;
use crate::error::{self, GithubError, Result};
use crate::http::{self, Auth};
use crate::source;

/// Number of redirects a single asset download may follow.
const MAX_REDIRECTS: usize = 3;

/// Hosts a release asset redirect may point at.
const DOWNLOAD_HOSTS: &[&str] = &[
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
    "raw.githubusercontent.com",
];

/// Accept header that asks the releases API for the asset bytes.
const ASSET_ACCEPT: &str = "application/octet-stream";

impl Client {
    /// Downloads a release asset by id, refusing bodies larger than `max_bytes`.
    ///
    /// Downloads are content-addressed by asset id, so a repeated download is
    /// served from the shared cache. The size limit is re-checked on cache
    /// hits. Redirects are handled manually so credentials are only sent to the
    /// initial API request and every hop is checked against an explicit host
    /// allowlist. URLs and `Location` values are deliberately never logged.
    ///
    /// # Errors
    ///
    /// Returns [`GithubError`] when `repo` is not in `owner/name` form, the
    /// repository or asset URL is invalid, the API request fails, a redirect is
    /// missing, untrusted, non-HTTPS or excessive, the response is
    /// unsuccessful, or the body exceeds `max_bytes`.
    pub async fn download_asset(
        &self,
        repo: &str,
        asset_id: u64,
        max_bytes: u64,
    ) -> Result<Vec<u8>> {
        let source = source::repository_id(repo)?;
        self.cached_download_asset(&source, asset_id, max_bytes)
            .await
    }

    /// Downloads a release asset without consulting the cache.
    pub(crate) async fn fetch_asset(
        &self,
        source: &RepositoryId,
        asset_id: u64,
        max_bytes: u64,
    ) -> Result<Vec<u8>> {
        let id = asset_id.to_string();
        let initial = http::repo_endpoint(source.locator(), &["releases", "assets", &id])?;
        let mut url = Url::parse(&initial)?;
        let mut hops = 0;
        loop {
            let auth = if hops == 0 {
                Auth::Token
            } else {
                Auth::Anonymous
            };
            let response = self
                .send_raw(Method::GET, url.as_str(), ASSET_ACCEPT, None, auth)
                .await?;
            let status = response.status();
            if status.is_redirection() {
                if hops >= MAX_REDIRECTS {
                    return Err(GithubError::TooManyRedirects);
                }
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(GithubError::MissingLocation)?;
                url = resolve_redirect(&url, location, hops == 0)?;
                hops += 1;
                continue;
            }
            if !status.is_success() {
                return Err(GithubError::Http {
                    status: status.as_u16(),
                    url: error::sanitize_url(url.as_str()),
                });
            }
            return read_limited(response, max_bytes).await;
        }
    }
}

/// Resolves a redirect target and checks that it is safe to follow.
///
/// `allow_api` permits a target on `api.github.com`, which is only relevant
/// while following the first response from the API.
fn resolve_redirect(current: &Url, location: &str, allow_api: bool) -> Result<Url> {
    let next = current
        .join(location)
        .map_err(|_| GithubError::MissingLocation)?;
    let host = next
        .host_str()
        .ok_or(GithubError::MissingLocation)?
        .to_owned();
    if next.scheme() != "https" {
        return Err(GithubError::InsecureRedirect { host });
    }
    let permitted = DOWNLOAD_HOSTS
        .iter()
        .any(|allowed| host.eq_ignore_ascii_case(allowed))
        || (allow_api && host.eq_ignore_ascii_case("api.github.com"));
    if !permitted {
        return Err(GithubError::UnsafeRedirect { host });
    }
    Ok(next)
}

/// Reads a response body, aborting as soon as it exceeds `max_bytes`.
async fn read_limited(mut response: Response, max_bytes: u64) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        let total = body
            .len()
            .checked_add(chunk.len())
            .ok_or(GithubError::AssetTooLarge { limit: max_bytes })?;
        if total as u128 > u128::from(max_bytes) {
            return Err(GithubError::AssetTooLarge { limit: max_bytes });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use url::Url;

    use super::DOWNLOAD_HOSTS;
    use crate::error::GithubError;

    #[test]
    fn follows_relative_redirects_on_allowed_hosts() -> Result<(), Box<dyn Error>> {
        let current = Url::parse("https://objects.githubusercontent.com/a/b")?;
        let next = super::resolve_redirect(&current, "../c?signature=secret", false)?;
        assert_eq!(
            next.as_str(),
            "https://objects.githubusercontent.com/c?signature=secret"
        );
        assert_eq!(next.host_str(), Some("objects.githubusercontent.com"));
        Ok(())
    }

    #[test]
    fn allows_the_api_host_only_on_the_first_hop() -> Result<(), Box<dyn Error>> {
        let current = Url::parse("https://api.github.com/repos/o/r/releases/assets/1")?;
        let next = super::resolve_redirect(&current, "https://api.github.com/next", true)?;
        assert_eq!(next.host_str(), Some("api.github.com"));
        assert!(
            matches!(
                super::resolve_redirect(&current, "https://api.github.com/next", false),
                Err(GithubError::UnsafeRedirect { .. })
            ),
            "api.github.com must not be allowed after the first hop"
        );
        Ok(())
    }

    #[test]
    fn rejects_untrusted_hosts_and_plain_http() -> Result<(), Box<dyn Error>> {
        let current = Url::parse("https://api.github.com/repos/o/r/releases/assets/1")?;
        assert!(
            matches!(
                super::resolve_redirect(&current, "https://example.invalid/asset", true),
                Err(GithubError::UnsafeRedirect { .. })
            ),
            "an unlisted redirect host must be refused"
        );
        assert!(
            matches!(
                super::resolve_redirect(&current, "http://github.com/asset", true),
                Err(GithubError::InsecureRedirect { .. })
            ),
            "a plain HTTP redirect must be refused"
        );
        assert!(
            matches!(
                super::resolve_redirect(&current, "https://github.com.evil.invalid/asset", true),
                Err(GithubError::UnsafeRedirect { .. })
            ),
            "a lookalike host must not match the allowlist"
        );
        Ok(())
    }

    #[test]
    fn accepts_every_allowlisted_download_host() -> Result<(), Box<dyn Error>> {
        let current = Url::parse("https://api.github.com/repos/o/r/releases/assets/1")?;
        for host in DOWNLOAD_HOSTS {
            let location = format!("https://{host}/asset");
            let next = super::resolve_redirect(&current, &location, false)?;
            assert_eq!(next.host_str(), Some(*host));
        }
        Ok(())
    }
}
