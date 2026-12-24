//! Container image references and registry mirror URL mapping.

use url::Url;

use astrarium_suite::manifest::{HOST_PLACEHOLDER, RegistryMirror};

/// An image resolved to its configured registry mirror.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedImage {
    /// The original image reference from the rendered manifests or kind config.
    pub(crate) image: String,
    /// The upstream registry host, normalized (`docker.io` for Docker Hub aliases).
    pub(crate) upstream: String,
    /// The mirror endpoint URL from the manifest, with `{host}` expanded.
    pub(crate) endpoint: Url,
    /// The registry v2 manifest URL used for the preflight check.
    pub(crate) manifest_url: Url,
    /// The image reference used to pull through the mirror on the host.
    pub(crate) mirror_reference: String,
}

/// One configured mirror with its endpoint expanded and parsed.
#[derive(Clone, Debug)]
pub(crate) struct Mirror {
    upstream: String,
    endpoint: Url,
    override_path: bool,
    api_base: String,
    endpoint_registry: String,
    docker_namespace: Option<String>,
}

impl Mirror {
    fn manifest_url(&self, repository: &str, reference: &str) -> Result<Url, String> {
        let raw = format!("{}/{repository}/manifests/{reference}", self.api_base);
        Url::parse(&raw).map_err(|error| format!("could not build manifest URL {raw:?}: {error}"))
    }

    fn mirror_reference(&self, repository: &str, suffix: &str) -> Result<String, String> {
        let namespace = self.docker_namespace.as_deref().ok_or_else(|| {
            format!(
                "mirror endpoint {} with override_path={} cannot be mapped to a Docker image reference",
                redacted_url(&self.endpoint),
                self.override_path
            )
        })?;
        let mut reference = String::new();
        reference.push_str(&self.endpoint_registry);
        reference.push('/');
        if !namespace.is_empty() {
            reference.push_str(namespace);
            reference.push('/');
        }
        reference.push_str(repository);
        reference.push_str(suffix);
        Ok(reference)
    }
}

/// Expands `{host}` placeholders and parses the configured registry mirrors.
///
/// # Errors
///
/// Returns a human-readable configuration error when an upstream is empty or
/// an endpoint is not a valid http(s) URL.
pub(crate) fn expand_mirrors(
    mirrors: &[RegistryMirror],
    host: Option<&str>,
) -> Result<Vec<Mirror>, String> {
    let mut expanded = Vec::with_capacity(mirrors.len());
    for mirror in mirrors {
        let upstream = mirror.upstream.trim().to_ascii_lowercase();
        if upstream.is_empty() {
            return Err("registry mirror upstream must not be empty".to_owned());
        }
        let endpoint_text = if mirror.endpoint.contains(HOST_PLACEHOLDER) {
            let resolved = host.filter(|value| !value.trim().is_empty()).ok_or_else(|| {
                format!(
                    "a registry mirror endpoint for {upstream} uses {HOST_PLACEHOLDER} but no host address was resolved"
                )
            })?;
            mirror.endpoint.replace(HOST_PLACEHOLDER, resolved)
        } else {
            mirror.endpoint.clone()
        };
        let endpoint = Url::parse(&endpoint_text)
            .map_err(|error| format!("mirror endpoint for {upstream} is not a URL: {error}"))?;
        if !matches!(endpoint.scheme(), "http" | "https") || endpoint.host_str().is_none() {
            return Err(format!(
                "mirror endpoint {} for {upstream} must be an http(s) URL with a host",
                redacted_url(&endpoint)
            ));
        }

        let path = endpoint.path().trim_end_matches('/').to_owned();
        let api_path = if mirror.override_path {
            if path.is_empty() {
                "/".to_owned()
            } else {
                path.clone()
            }
        } else if path.is_empty() {
            "/v2".to_owned()
        } else {
            format!("{path}/v2")
        };
        let mut base = endpoint.clone();
        base.set_path(&api_path);
        base.set_query(None);
        base.set_fragment(None);
        let api_base = base.as_str().trim_end_matches('/').to_owned();
        let endpoint_registry = registry_from_url(&endpoint)?;
        let docker_namespace = docker_namespace(&path, mirror.override_path);
        expanded.push(Mirror {
            upstream,
            endpoint,
            override_path: mirror.override_path,
            api_base,
            endpoint_registry,
            docker_namespace,
        });
    }
    Ok(expanded)
}

fn registry_from_url(url: &Url) -> Result<String, String> {
    let host = url
        .host_str()
        .ok_or_else(|| format!("mirror endpoint {} has no host", redacted_url(url)))?;
    Ok(url
        .port()
        .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")))
}

fn docker_namespace(path: &str, override_path: bool) -> Option<String> {
    if !override_path {
        return path.is_empty().then(String::new);
    }
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() || trimmed == "v2" {
        return Some(String::new());
    }
    trimmed
        .strip_prefix("v2/")
        .map(|rest| rest.trim_matches('/').to_owned())
}

/// A parsed image reference with Docker Hub normalization applied.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedReference {
    raw_registry: Option<String>,
    upstream: String,
    repository: String,
    tag: Option<String>,
    digest: Option<String>,
}

impl ParsedReference {
    fn manifest_reference(&self) -> String {
        self.digest.as_ref().map_or_else(
            || self.tag.clone().unwrap_or_else(|| "latest".to_owned()),
            Clone::clone,
        )
    }

    fn suffix(&self) -> String {
        self.digest.as_ref().map_or_else(
            || format!(":{}", self.tag.as_deref().unwrap_or("latest")),
            |digest| format!("@{digest}"),
        )
    }
}

fn parse_reference(image: &str) -> Result<ParsedReference, String> {
    let trimmed = image.trim();
    if trimmed.is_empty() {
        return Err("empty image reference".to_owned());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(format!("image reference {image:?} contains whitespace"));
    }
    let (name_part, digest) = match trimmed.rsplit_once('@') {
        Some((left, right)) => {
            if left.is_empty() || right.is_empty() || left.contains('@') {
                return Err(format!("image reference {image:?} has a malformed digest"));
            }
            (left, Some(right.to_owned()))
        }
        None => (trimmed, None),
    };
    let (raw_registry, name) = match name_part.split_once('/') {
        Some((first, rest))
            if first.contains('.')
                || first.contains(':')
                || first.eq_ignore_ascii_case("localhost") =>
        {
            if rest.is_empty() {
                return Err(format!("image reference {image:?} has no repository"));
            }
            (Some(first.to_owned()), rest)
        }
        _ => (None, name_part),
    };
    let last_slash = name.rfind('/');
    let tag_separator = name
        .rfind(':')
        .filter(|separator| last_slash.is_none_or(|slash| *separator > slash));
    let (raw_repository, tag) = match tag_separator {
        Some(separator) => {
            let tag = &name[separator + 1..];
            if tag.is_empty() {
                return Err(format!("image reference {image:?} has an empty tag"));
            }
            (&name[..separator], Some(tag.to_owned()))
        }
        None => (name, None),
    };
    validate_repository(raw_repository, image)?;

    let upstream = match raw_registry.as_deref() {
        None => "docker.io".to_owned(),
        Some(host)
            if matches!(
                host.to_ascii_lowercase().as_str(),
                "docker.io" | "index.docker.io" | "registry-1.docker.io"
            ) =>
        {
            "docker.io".to_owned()
        }
        Some(host) => host.to_ascii_lowercase(),
    };
    let mut parsed = ParsedReference {
        raw_registry,
        upstream,
        repository: raw_repository.to_owned(),
        tag,
        digest,
    };
    if parsed.upstream == "docker.io" && !parsed.repository.contains('/') {
        parsed.repository = format!("library/{}", parsed.repository);
    }
    Ok(parsed)
}

fn validate_repository(repository: &str, original: &str) -> Result<(), String> {
    if repository.is_empty()
        || repository.starts_with('/')
        || repository.ends_with('/')
        || repository.contains("//")
        || repository.chars().any(|character| {
            character.is_whitespace() || matches!(character, ':' | '@' | '?' | '#')
        })
        || repository
            .split('/')
            .any(|component| component.is_empty() || component == "." || component == "..")
    {
        return Err(format!(
            "image reference {original:?} has an invalid repository {repository:?}"
        ));
    }
    Ok(())
}

/// Resolves `image` to its configured registry mirror.
///
/// Returns `Ok(None)` when no mirror is configured for the image's upstream
/// host. An image that already names a mirror host is normalized against the
/// mirror's API path instead of being prefixed a second time, and a mirror
/// host reference that does not match a configured path prefix passes through
/// using the standard `/v2` mirror path.
///
/// # Errors
///
/// Returns a human-readable reason when the image reference or the configured
/// mirror endpoint is malformed.
pub(crate) fn resolve_image(
    image: &str,
    mirrors: &[Mirror],
) -> Result<Option<ResolvedImage>, String> {
    let parsed = parse_reference(image)?;
    let reference = parsed.manifest_reference();
    let suffix = parsed.suffix();

    if let Some(raw_registry) = parsed.raw_registry.as_deref() {
        let endpoint_matches: Vec<&Mirror> = mirrors
            .iter()
            .filter(|mirror| mirror.endpoint_registry.eq_ignore_ascii_case(raw_registry))
            .collect();
        if !endpoint_matches.is_empty() {
            for mirror in &endpoint_matches {
                let Some(namespace) = mirror
                    .docker_namespace
                    .as_deref()
                    .filter(|namespace| !namespace.is_empty())
                else {
                    continue;
                };
                if let Some(rest) = parsed.repository.strip_prefix(&format!("{namespace}/")) {
                    return build_resolved(
                        image,
                        mirror,
                        mirror.upstream.clone(),
                        rest,
                        &reference,
                        &suffix,
                    )
                    .map(Some);
                }
            }
            let first_segment = parsed.repository.split('/').next().unwrap_or_default();
            if let Some(mirror) = endpoint_matches
                .iter()
                .find(|mirror| {
                    mirror.docker_namespace.as_deref() == Some("")
                        && mirror.upstream == first_segment
                })
                .or_else(|| {
                    endpoint_matches
                        .iter()
                        .find(|mirror| mirror.docker_namespace.as_deref() == Some(""))
                })
            {
                return build_resolved(
                    image,
                    mirror,
                    mirror.upstream.clone(),
                    &parsed.repository,
                    &reference,
                    &suffix,
                )
                .map(Some);
            }
            return build_passthrough(image, endpoint_matches[0], &parsed, &reference, &suffix)
                .map(Some);
        }
    }

    let Some(mirror) = mirrors
        .iter()
        .find(|mirror| mirror.upstream == parsed.upstream)
    else {
        return Ok(None);
    };
    build_resolved(
        image,
        mirror,
        parsed.upstream.clone(),
        &parsed.repository,
        &reference,
        &suffix,
    )
    .map(Some)
}

fn build_resolved(
    image: &str,
    mirror: &Mirror,
    upstream: String,
    repository: &str,
    reference: &str,
    suffix: &str,
) -> Result<ResolvedImage, String> {
    validate_repository(repository, image)?;
    let manifest_url = mirror.manifest_url(repository, reference)?;
    let mirror_reference = mirror.mirror_reference(repository, suffix)?;
    Ok(ResolvedImage {
        image: image.to_owned(),
        upstream,
        endpoint: mirror.endpoint.clone(),
        manifest_url,
        mirror_reference,
    })
}

fn build_passthrough(
    image: &str,
    mirror: &Mirror,
    parsed: &ParsedReference,
    reference: &str,
    suffix: &str,
) -> Result<ResolvedImage, String> {
    validate_repository(&parsed.repository, image)?;
    let mut base = mirror.endpoint.clone();
    base.set_path("/v2");
    base.set_query(None);
    base.set_fragment(None);
    let api_base = base.as_str().trim_end_matches('/').to_owned();
    let raw = format!("{api_base}/{}/manifests/{reference}", parsed.repository);
    let manifest_url = Url::parse(&raw)
        .map_err(|error| format!("could not build manifest URL {raw:?}: {error}"))?;
    Ok(ResolvedImage {
        image: image.to_owned(),
        upstream: mirror.upstream.clone(),
        endpoint: mirror.endpoint.clone(),
        manifest_url,
        mirror_reference: format!(
            "{}/{}{}",
            mirror.endpoint_registry, parsed.repository, suffix
        ),
    })
}

/// Formats a URL without user information or fragments for logs and errors.
#[must_use]
pub(crate) fn redacted_url(url: &Url) -> String {
    let mut redacted = url.clone();
    let _ = redacted.set_username("");
    let _ = redacted.set_password(None);
    redacted.set_fragment(None);
    redacted.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mirror(upstream: &str, endpoint: &str, override_path: bool) -> RegistryMirror {
        RegistryMirror {
            upstream: upstream.to_owned(),
            endpoint: endpoint.to_owned(),
            override_path,
            fallback: false,
        }
    }

    fn test_mirrors() -> Vec<Mirror> {
        let config = vec![
            mirror(
                "docker.io",
                "https://registry.example.com/v2/docker.io",
                true,
            ),
            mirror("ghcr.io", "https://registry.example.com/v2/ghcr.io", true),
            mirror(
                "registry.k8s.io",
                "https://registry.example.com/v2/registry.k8s.io",
                true,
            ),
            mirror("localhost:5000", "http://mirror.example:6000", false),
        ];
        expand_mirrors(&config, None).expect("expanded mirrors")
    }

    fn resolved(image: &str) -> ResolvedImage {
        resolve_image(image, &test_mirrors())
            .expect("resolution")
            .expect("mirror matched")
    }

    #[test]
    fn docker_hub_shorthand_gets_library_and_latest_tag() {
        let image = resolved("busybox");
        assert_eq!(image.upstream, "docker.io");
        assert_eq!(
            image.manifest_url.as_str(),
            "https://registry.example.com/v2/docker.io/library/busybox/manifests/latest"
        );
        assert_eq!(
            image.mirror_reference,
            "registry.example.com/docker.io/library/busybox:latest"
        );

        let tagged = resolved("busybox:1.37.0");
        assert_eq!(
            tagged.manifest_url.as_str(),
            "https://registry.example.com/v2/docker.io/library/busybox/manifests/1.37.0"
        );
        assert_eq!(
            tagged.mirror_reference,
            "registry.example.com/docker.io/library/busybox:1.37.0"
        );
    }

    #[test]
    fn docker_hub_namespaces_and_aliases_normalize() {
        let namespaced = resolved("owner/app:1");
        assert_eq!(
            namespaced.manifest_url.as_str(),
            "https://registry.example.com/v2/docker.io/owner/app/manifests/1"
        );

        let explicit = resolved("docker.io/library/nginx:1.27");
        assert_eq!(explicit.upstream, "docker.io");
        assert_eq!(
            explicit.manifest_url.as_str(),
            "https://registry.example.com/v2/docker.io/library/nginx/manifests/1.27"
        );

        let alias = resolved("registry-1.docker.io/library/nginx:1.27");
        assert_eq!(alias.upstream, "docker.io");
        assert_eq!(
            alias.manifest_url.as_str(),
            "https://registry.example.com/v2/docker.io/library/nginx/manifests/1.27"
        );
    }

    #[test]
    fn digest_and_other_upstreams_preserve_paths() {
        let digest = resolved("nginx@sha256:abcdef");
        assert_eq!(
            digest.manifest_url.as_str(),
            "https://registry.example.com/v2/docker.io/library/nginx/manifests/sha256:abcdef"
        );
        assert_eq!(
            digest.mirror_reference,
            "registry.example.com/docker.io/library/nginx@sha256:abcdef"
        );

        let ghcr = resolved("ghcr.io/owner/app:1.2.3");
        assert_eq!(ghcr.upstream, "ghcr.io");
        assert_eq!(
            ghcr.manifest_url.as_str(),
            "https://registry.example.com/v2/ghcr.io/owner/app/manifests/1.2.3"
        );
        assert_eq!(
            ghcr.mirror_reference,
            "registry.example.com/ghcr.io/owner/app:1.2.3"
        );

        let k8s = resolved("registry.k8s.io/pause:3.10");
        assert_eq!(
            k8s.manifest_url.as_str(),
            "https://registry.example.com/v2/registry.k8s.io/pause/manifests/3.10"
        );
        assert_eq!(
            k8s.mirror_reference,
            "registry.example.com/registry.k8s.io/pause:3.10"
        );
    }

    #[test]
    fn already_mirror_prefixed_images_are_not_prefixed_twice() {
        let image = resolved("registry.example.com/docker.io/library/busybox:1.37.0");
        assert_eq!(image.upstream, "docker.io");
        assert_eq!(
            image.manifest_url.as_str(),
            "https://registry.example.com/v2/docker.io/library/busybox/manifests/1.37.0"
        );
        assert_eq!(
            image.mirror_reference,
            "registry.example.com/docker.io/library/busybox:1.37.0"
        );

        let mut configs = test_mirrors();
        let docker = &mut configs[0];
        let already = resolve_image(
            &format!(
                "{}/docker.io/library/busybox:1.37.0",
                docker.endpoint_registry
            ),
            std::slice::from_ref(docker),
        )
        .expect("resolution")
        .expect("mirror matched");
        assert_eq!(already.mirror_reference, image.mirror_reference);
    }

    #[test]
    fn image_on_mirror_host_without_configured_namespace_passes_through() {
        let image = resolved("registry.example.com/other/library/demo:1");
        assert_eq!(
            image.manifest_url.as_str(),
            "https://registry.example.com/v2/other/library/demo/manifests/1"
        );
        assert_eq!(
            image.mirror_reference,
            "registry.example.com/other/library/demo:1"
        );
    }

    #[test]
    fn port_registry_without_mirror_namespace_uses_transparent_mirror_path() {
        let image = resolved("localhost:5000/team/app:v1");
        assert_eq!(image.upstream, "localhost:5000");
        assert_eq!(
            image.manifest_url.as_str(),
            "http://mirror.example:6000/v2/team/app/manifests/v1"
        );
        assert_eq!(image.mirror_reference, "mirror.example:6000/team/app:v1");
    }

    #[test]
    fn host_placeholder_is_expanded_and_unmirrored_hosts_are_skipped() {
        let config = vec![mirror("docker.io", "http://{host}:5000", false)];
        let expanded = expand_mirrors(&config, Some("192.0.2.10")).expect("expanded");
        let image = resolve_image("busybox:1", &expanded)
            .expect("resolution")
            .expect("matched");
        assert_eq!(
            image.manifest_url.as_str(),
            "http://192.0.2.10:5000/v2/library/busybox/manifests/1"
        );
        assert_eq!(image.mirror_reference, "192.0.2.10:5000/library/busybox:1");

        let missing = resolve_image("quay.io/team/app:1", &expanded).expect("resolution");
        assert!(missing.is_none());
    }

    #[test]
    fn malformed_references_and_mirror_configurations_are_rejected() {
        let mirrors = test_mirrors();
        for image in [
            "",
            "repo:",
            ":",
            "registry.example.com//repo:1",
            "repo@@sha256:1",
        ] {
            assert!(resolve_image(image, &mirrors).is_err(), "{image:?}");
        }

        let error = expand_mirrors(
            &[mirror("docker.io", "{host}:5000", false)],
            Some("192.0.2.10"),
        )
        .expect_err("missing scheme");
        assert!(error.contains("is not a URL"), "{error}");

        let error = expand_mirrors(&[mirror("docker.io", "http://{host}:5000", false)], None)
            .expect_err("missing host");
        assert!(error.contains("no host address"), "{error}");
    }

    #[test]
    fn redacted_urls_hide_user_information() {
        let url =
            Url::parse("https://user:secret@registry.example.com/v2/docker.io?x=1").expect("url");
        let redacted = redacted_url(&url);
        assert!(!redacted.contains("user"));
        assert!(!redacted.contains("secret"));
        assert!(redacted.contains("registry.example.com/v2/docker.io"));
    }
}
