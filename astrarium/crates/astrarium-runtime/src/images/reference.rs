//! Container image references and registry mirror URL mapping.

use url::{Host, Url};

use astrarium_kube::cluster::{
    ClusterError, validate_registry_authority, validate_registry_mirrors,
};
use astrarium_suite::manifest::RegistryMirror;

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
    /// The image reference used to pull through the mirror on the host, or a
    /// clear error when the mirror endpoint host is valid for containerd but
    /// not for host-side Docker image references.
    pub(crate) mirror_reference: Result<String, String>,
}

/// One configured mirror with its endpoint expanded and parsed.
#[derive(Clone, Debug)]
pub(crate) struct Mirror {
    upstream: String,
    endpoint: Url,
    override_path: bool,
    api_base: Url,
    endpoint_registry: String,
    docker_namespace: Option<String>,
}

impl Mirror {
    fn manifest_url(&self, repository: &str, reference: &str) -> Result<Url, String> {
        let mut url = self.api_base.clone();
        push_manifest_path(&mut url, repository, reference)?;
        Ok(url)
    }

    fn docker_registry_error(&self) -> Option<String> {
        validate_registry_authority(&self.endpoint_registry)
            .err()
            .map(|error| {
                format!(
                    "mirror endpoint {} cannot be used for host image pulls with Docker: {}",
                    self.endpoint,
                    registry_error_message(error)
                )
            })
    }

    fn mirror_reference(&self, repository: &str, suffix: &str) -> Result<String, String> {
        if let Some(error) = self.docker_registry_error() {
            return Err(error);
        }
        let namespace = self.docker_namespace.as_deref().ok_or_else(|| {
            format!(
                "mirror endpoint {} with override_path={} cannot be mapped to a Docker image reference",
                self.endpoint,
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

/// Expands `{host}` placeholders and validates the configured registry
/// mirrors using the shared cluster registry validation.
///
/// # Errors
///
/// Returns a human-readable configuration error when an upstream or endpoint
/// is invalid, a placeholder cannot be resolved, or mirrors collide.
pub(crate) fn expand_mirrors(
    mirrors: &[RegistryMirror],
    host: Option<&str>,
) -> Result<Vec<Mirror>, String> {
    let validated = validate_registry_mirrors(mirrors, host).map_err(registry_error_message)?;
    let mut expanded = Vec::with_capacity(validated.len());
    for mirror in validated {
        let endpoint = mirror.endpoint;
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
        let mut api_base = endpoint.clone();
        api_base.set_path(&api_path);
        api_base.set_query(None);
        api_base.set_fragment(None);
        let endpoint_registry = registry_from_url(&endpoint)?;
        let docker_namespace = docker_namespace(&path, mirror.override_path);
        expanded.push(Mirror {
            upstream: mirror.upstream,
            endpoint,
            override_path: mirror.override_path,
            api_base,
            endpoint_registry,
            docker_namespace,
        });
    }
    Ok(expanded)
}

fn registry_error_message(error: ClusterError) -> String {
    match error {
        ClusterError::Registry(message) => message,
        other => other.to_string(),
    }
}

fn registry_from_url(url: &Url) -> Result<String, String> {
    let host = match url.host() {
        Some(Host::Ipv4(address)) => address.to_string(),
        Some(Host::Ipv6(address)) => format!("[{address}]"),
        Some(Host::Domain(domain)) => domain.to_owned(),
        None => {
            return Err(format!("mirror endpoint {url} has no host"));
        }
    };
    Ok(url
        .port()
        .map_or_else(|| host.clone(), |port| format!("{host}:{port}")))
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

fn push_manifest_path(url: &mut Url, repository: &str, reference: &str) -> Result<(), String> {
    let mut segments = url
        .path_segments_mut()
        .map_err(|()| "mirror endpoint cannot be used as a URL base".to_owned())?;
    segments.pop_if_empty();
    for component in repository.split('/') {
        segments.push(component);
    }
    segments.push("manifests");
    segments.push(reference);
    drop(segments);
    Ok(())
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
    if image.is_empty() {
        return Err("empty image reference".to_owned());
    }
    if image.chars().any(char::is_whitespace) {
        return Err(format!("image reference {image:?} contains whitespace"));
    }
    let (name_part, digest) = match image.split_once('@') {
        Some((left, right)) => {
            if left.is_empty() || right.is_empty() || right.contains('@') {
                return Err(format!("image reference {image:?} has a malformed digest"));
            }
            validate_digest(right, image)?;
            (left, Some(right.to_owned()))
        }
        None => (image, None),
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
            let registry = validate_registry_authority(first).map_err(|error| {
                format!(
                    "image reference {image:?} has an invalid registry: {}",
                    registry_error_message(error)
                )
            })?;
            (Some(registry), rest)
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
            validate_tag(tag, image)?;
            (&name[..separator], Some(tag.to_owned()))
        }
        None => (name, None),
    };
    validate_repository(raw_repository, image)?;

    let upstream = match raw_registry.as_deref() {
        None | Some("docker.io" | "index.docker.io" | "registry-1.docker.io") => {
            "docker.io".to_owned()
        }
        Some(host) => host.to_owned(),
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

fn validate_repository(repository: &str, image: &str) -> Result<(), String> {
    if repository.is_empty() {
        return Err(format!("image reference {image:?} has an empty repository"));
    }
    for component in repository.split('/') {
        if !valid_repository_component(component) {
            return Err(format!(
                "image reference {image:?} has an invalid repository {repository:?}"
            ));
        }
    }
    Ok(())
}

fn valid_repository_component(component: &str) -> bool {
    let bytes = component.as_bytes();
    let mut index = 0;
    while index < bytes.len() && is_repository_alphanumeric(bytes[index]) {
        index += 1;
    }
    if index == 0 {
        return false;
    }
    while index < bytes.len() {
        match bytes[index] {
            b'.' => index += 1,
            b'_' => {
                if bytes.get(index + 1) == Some(&b'_') {
                    index += 2;
                } else {
                    index += 1;
                }
            }
            b'-' => {
                while bytes.get(index) == Some(&b'-') {
                    index += 1;
                }
            }
            _ => return false,
        }
        let alphanumeric_start = index;
        while index < bytes.len() && is_repository_alphanumeric(bytes[index]) {
            index += 1;
        }
        if index == alphanumeric_start {
            return false;
        }
    }
    true
}

const fn is_repository_alphanumeric(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

fn validate_tag(tag: &str, image: &str) -> Result<(), String> {
    let bytes = tag.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return Err(format!(
            "image reference {image:?} has an invalid tag {tag:?}"
        ));
    }
    let first_ok = bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_';
    let rest_ok = bytes[1..]
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'_' | b'.' | b'-'));
    if !first_ok || !rest_ok {
        return Err(format!(
            "image reference {image:?} has an invalid tag {tag:?}"
        ));
    }
    Ok(())
}

fn validate_digest(digest: &str, image: &str) -> Result<(), String> {
    let (algorithm, encoded) = digest
        .split_once(':')
        .ok_or_else(|| format!("image reference {image:?} has a malformed digest"))?;
    if !valid_digest_algorithm(algorithm)
        || encoded.len() < 32
        || !encoded.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(format!(
            "image reference {image:?} has a malformed digest {digest:?}"
        ));
    }
    Ok(())
}

fn valid_digest_algorithm(algorithm: &str) -> bool {
    let bytes = algorithm.as_bytes();
    if bytes.first().is_none_or(|byte| !byte.is_ascii_alphabetic()) {
        return false;
    }
    let mut index = 1;
    while index < bytes.len() && bytes[index].is_ascii_alphanumeric() {
        index += 1;
    }
    while index < bytes.len() {
        if !matches!(bytes[index], b'-' | b'_' | b'+' | b'.') {
            return false;
        }
        index += 1;
        if bytes
            .get(index)
            .is_none_or(|byte| !byte.is_ascii_alphabetic())
        {
            return false;
        }
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_alphanumeric() {
            index += 1;
        }
    }
    true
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
    let mirror_reference = mirror.mirror_reference(repository, suffix);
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
    push_manifest_path(&mut base, &parsed.repository, reference)?;
    let mirror_reference = mirror.docker_registry_error().map_or_else(
        || {
            Ok(format!(
                "{}/{}{}",
                mirror.endpoint_registry, parsed.repository, suffix
            ))
        },
        Err,
    );
    Ok(ResolvedImage {
        image: image.to_owned(),
        upstream: mirror.upstream.clone(),
        endpoint: mirror.endpoint.clone(),
        manifest_url: base,
        mirror_reference,
    })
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

    fn mirror_ref(image: &ResolvedImage) -> &str {
        image
            .mirror_reference
            .as_ref()
            .expect("mirror reference")
            .as_str()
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
            mirror_ref(&image),
            "registry.example.com/docker.io/library/busybox:latest"
        );

        let tagged = resolved("busybox:1.37.0");
        assert_eq!(
            tagged.manifest_url.as_str(),
            "https://registry.example.com/v2/docker.io/library/busybox/manifests/1.37.0"
        );
        assert_eq!(
            mirror_ref(&tagged),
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
        let digest_hex = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
        let digest = resolved(&format!("nginx@sha256:{digest_hex}"));
        assert_eq!(
            digest.manifest_url.as_str(),
            format!(
                "https://registry.example.com/v2/docker.io/library/nginx/manifests/sha256:{digest_hex}"
            )
        );
        assert_eq!(
            mirror_ref(&digest),
            format!("registry.example.com/docker.io/library/nginx@sha256:{digest_hex}")
        );
        let uppercase = resolved(&format!("nginx@SHA256:{digest_hex}"));
        assert!(mirror_ref(&uppercase).contains("@SHA256:"));
        assert!(digest.manifest_url.query().is_none());
        assert!(digest.manifest_url.fragment().is_none());

        let ghcr = resolved("ghcr.io/owner/app:1.2.3");
        assert_eq!(ghcr.upstream, "ghcr.io");
        assert_eq!(
            ghcr.manifest_url.as_str(),
            "https://registry.example.com/v2/ghcr.io/owner/app/manifests/1.2.3"
        );
        assert_eq!(
            mirror_ref(&ghcr),
            "registry.example.com/ghcr.io/owner/app:1.2.3"
        );

        let k8s = resolved("registry.k8s.io/pause:3.10");
        assert_eq!(
            k8s.manifest_url.as_str(),
            "https://registry.example.com/v2/registry.k8s.io/pause/manifests/3.10"
        );
        assert_eq!(
            mirror_ref(&k8s),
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
            mirror_ref(&image),
            "registry.example.com/docker.io/library/busybox:1.37.0"
        );

        let configs = test_mirrors();
        let docker = &configs[0];
        let already = resolve_image(
            &format!(
                "{}/docker.io/library/busybox:1.37.0",
                docker.endpoint_registry
            ),
            std::slice::from_ref(docker),
        )
        .expect("resolution")
        .expect("mirror matched");
        assert_eq!(mirror_ref(&already), mirror_ref(&image));
    }

    #[test]
    fn docker_hub_alias_upstream_matches_normalized_image_upstreams() {
        let config = vec![mirror(
            "registry-1.docker.io",
            "https://registry.example.com/v2/docker.io",
            true,
        )];
        let mirrors = expand_mirrors(&config, None).expect("expanded mirrors");
        assert_eq!(mirrors[0].upstream, "docker.io");
        for (image, expected_url) in [
            (
                "busybox:1",
                "https://registry.example.com/v2/docker.io/library/busybox/manifests/1",
            ),
            (
                "registry-1.docker.io/library/nginx:1",
                "https://registry.example.com/v2/docker.io/library/nginx/manifests/1",
            ),
        ] {
            let resolved = resolve_image(image, &mirrors)
                .expect("resolution")
                .expect("matched alias mirror");
            assert_eq!(resolved.upstream, "docker.io");
            assert_eq!(resolved.manifest_url.as_str(), expected_url);
        }
    }

    #[test]
    fn image_on_mirror_host_without_configured_namespace_passes_through() {
        let image = resolved("registry.example.com/other/library/demo:1");
        assert_eq!(
            image.manifest_url.as_str(),
            "https://registry.example.com/v2/other/library/demo/manifests/1"
        );
        assert_eq!(
            mirror_ref(&image),
            "registry.example.com/other/library/demo:1"
        );
    }

    #[test]
    fn port_and_ipv6_registries_are_supported() {
        let image = resolved("localhost:5000/team/app:v1");
        assert_eq!(image.upstream, "localhost:5000");
        assert_eq!(
            image.manifest_url.as_str(),
            "http://mirror.example:6000/v2/team/app/manifests/v1"
        );
        assert_eq!(mirror_ref(&image), "mirror.example:6000/team/app:v1");

        let ipv6 = expand_mirrors(
            &[mirror(
                "[2001:db8::1]:5000",
                "https://registry.example.com/v2/ipv6",
                true,
            )],
            None,
        )
        .expect("mirrors");
        let image = resolve_image("[2001:db8::1]:5000/team/app:1", &ipv6)
            .expect("resolution")
            .expect("matched");
        assert_eq!(
            image.manifest_url.as_str(),
            "https://registry.example.com/v2/ipv6/team/app/manifests/1"
        );
        assert_eq!(mirror_ref(&image), "registry.example.com/ipv6/team/app:1");

        let long_tag = format!("a{}", "b".repeat(127));
        let image = resolved(&format!("busybox:{long_tag}"));
        assert!(
            image
                .manifest_url
                .as_str()
                .ends_with(&format!("/manifests/{long_tag}"))
        );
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
        assert_eq!(mirror_ref(&image), "192.0.2.10:5000/library/busybox:1");

        let missing = resolve_image("quay.io/team/app:1", &expanded).expect("resolution");
        assert!(missing.is_none());
    }

    #[test]
    fn repository_separator_grammar_matches_docker_reference() {
        for image in [
            "my__app:1",
            "my--app:1",
            "my---app:1",
            "my.app:1",
            "my_app:1",
            "a----b:1",
            "a__b:1",
        ] {
            let resolved_image = resolved(image);
            assert_eq!(resolved_image.image, image);
        }
        for image in [
            "a___b:1", "a..b:1", "a._b:1", "a-_b:1", "-app:1", "_app:1", ".app:1", "app-:1",
            "app_:1", "app.:1",
        ] {
            assert!(resolve_image(image, &test_mirrors()).is_err(), "{image:?}");
        }
    }

    #[test]
    fn digest_grammar_requires_letter_algorithm_and_32_hex_chars() {
        let valid_hex = "a".repeat(32);
        let valid = format!("busybox@sha256:{valid_hex}");
        assert!(
            resolve_image(&valid, &test_mirrors())
                .expect("resolution")
                .is_some()
        );
        let uppercase = format!("busybox@SHA256:{valid_hex}");
        assert!(
            resolve_image(&uppercase, &test_mirrors())
                .expect("resolution")
                .is_some()
        );
        let separator_letter = format!("busybox@sha-abc:{valid_hex}");
        assert!(
            resolve_image(&separator_letter, &test_mirrors())
                .expect("resolution")
                .is_some()
        );
        for digest in [
            format!("busybox@sha256:{}", "a".repeat(31)),
            "busybox@sha256:a".to_owned(),
            "busybox@sha256:abcdef0123456789".to_owned(),
            format!("busybox@1sha256:{valid_hex}"),
            format!("busybox@sha-256:{valid_hex}"),
            format!("busybox@sha__abc:{valid_hex}"),
            format!("busybox@sha256:{}", "z".repeat(32)),
        ] {
            assert!(
                resolve_image(&digest, &test_mirrors()).is_err(),
                "{digest:?}"
            );
        }
    }

    #[test]
    fn single_label_endpoint_supports_preflight_but_not_docker_mirror_refs() {
        let config = vec![mirror("docker.io", "http://registry", true)];
        let expanded = expand_mirrors(&config, None).expect("expanded");
        let image = resolve_image("busybox:1", &expanded)
            .expect("resolution")
            .expect("matched");
        assert_eq!(
            image.manifest_url.as_str(),
            "http://registry/library/busybox/manifests/1"
        );
        assert!(image.mirror_reference.is_err());
        assert!(
            image
                .mirror_reference
                .as_ref()
                .expect_err("docker mirror ref")
                .contains("cannot be used for host image pulls"),
            "{:?}",
            image.mirror_reference
        );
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
            "busybox:1?x",
            "busybox:1#x",
            "busybox@notadigest",
            "busybox@sha256:../../x",
            "busybox@sha256:xyz",
            "foo:bar/baz:1",
            "Busybox:1",
            "ghcr.io/Owner/App:1",
            "ghcr.io/foo%2fbar:1",
            "ghcr.io/foo\\bar:1",
            "ghcr.io/foo/bar:ü",
            "ghcr.io/foo_bar/../baz:1",
            "ghcr.io/foo..bar:1",
            "busybox:.",
            "busybox:-bad",
            &format!("busybox:{}", "a".repeat(129)),
            "registry.example.com:0/repo:1",
            "registry.example.com:65536/repo:1",
            "registry.example.com:abc/repo:1",
        ] {
            assert!(resolve_image(image, &mirrors).is_err(), "{image:?}");
        }

        let error = resolve_image("foo:bar/baz:1", &mirrors).expect_err("invalid registry");
        assert!(error.contains("invalid registry"), "{error}");

        let error = expand_mirrors(
            &[mirror("docker.io", "{host}:5000", false)],
            Some("192.0.2.10"),
        )
        .expect_err("missing scheme");
        assert!(error.contains("is not a URL"), "{error}");

        let error = expand_mirrors(&[mirror("docker.io", "http://{host}:5000", false)], None)
            .expect_err("missing host");
        assert!(error.contains("no host address"), "{error}");

        for config in [
            vec![mirror(
                "ghcr.io/path",
                "https://registry.example.com",
                false,
            )],
            vec![mirror("ghcr..io", "https://registry.example.com", false)],
            vec![mirror("mirror", "https://registry.example.com", false)],
            vec![mirror("docker.io", "https://-bad.example.com", false)],
            vec![
                mirror(
                    "docker.io",
                    "https://registry.example.com/v2/docker.io",
                    true,
                ),
                mirror(
                    "docker.io",
                    "https://registry.example.com/v2/docker.io",
                    true,
                ),
            ],
            vec![
                mirror(
                    "docker.io",
                    "https://registry.example.com/v2/docker.io",
                    true,
                ),
                mirror(
                    "registry-1.docker.io",
                    "https://registry.example.com/v2/registry-1.docker.io",
                    true,
                ),
            ],
        ] {
            assert!(expand_mirrors(&config, None).is_err(), "{config:?}");
        }

        for endpoint in [
            "https://user:secret@registry.example.com/v2/docker.io",
            "https://registry.example.com/v2/docker.io?token=secret",
            "https://registry.example.com/v2/docker.io#frag",
        ] {
            let error = expand_mirrors(&[mirror("docker.io", endpoint, true)], None)
                .expect_err("unsafe endpoint");
            assert!(!error.contains("user"), "{error}");
            assert!(!error.contains("secret"), "{error}");
            assert!(!error.contains("token"), "{error}");
        }
    }
}
