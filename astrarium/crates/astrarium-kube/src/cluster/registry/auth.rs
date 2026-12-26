//! Node registry authentication.
//!
//! Astrarium either mounts an explicit Docker `config.json` or generates one
//! from credentials in the environment. The generated file lists the upstream
//! hosts, Docker Hub aliases and mirror endpoints so kubelet finds credentials
//! before containerd applies the mirror.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

use super::mirror::MirrorMount;
use crate::cluster::ClusterError;
use crate::cluster::registry::validate::ValidatedRegistryMirror;

/// Environment variable pointing at a plain Docker config.json whose
/// credentials are mounted into every node for registry pulls.
pub(super) const AUTH_FILE_ENV: &str = "ASTRARIUM_REGISTRY_AUTH_FILE";

/// Username for generating the node Docker config when no explicit auth file
/// is configured.
pub(super) const AUTH_USER_ENV: &str = "ASTRARIUM_REGISTRY_USER";

/// Password for generating the node Docker config when no explicit auth file
/// is configured.
pub(super) const AUTH_PASSWORD_ENV: &str = "ASTRARIUM_REGISTRY_PASSWORD";

/// The path kubelet reads registry credentials from in a kind node.
const KUBELET_AUTH_FILE: &str = "/var/lib/kubelet/config.json";

fn auth_hosts(mirrors: &[ValidatedRegistryMirror]) -> BTreeSet<String> {
    let mut hosts = BTreeSet::new();
    for mirror in mirrors {
        hosts.insert(mirror.upstream.clone());
        if mirror.upstream == "docker.io" {
            hosts.insert("registry-1.docker.io".to_owned());
            hosts.insert("index.docker.io".to_owned());
        }
        if let Some(host) = mirror.endpoint.host_str() {
            hosts.insert(host.to_owned());
        }
    }
    hosts
}

pub(super) fn write_auth_file(
    path: &Path,
    mirrors: &[ValidatedRegistryMirror],
    user: &str,
    password: &str,
) -> Result<(), ClusterError> {
    use base64::Engine as _;

    let encoded = STANDARD.encode(format!("{user}:{password}"));
    let auths: BTreeMap<String, Value> = auth_hosts(mirrors)
        .into_iter()
        .map(|host| (host, serde_json::json!({ "auth": encoded.clone() })))
        .collect();
    let contents = serde_json::to_vec_pretty(&serde_json::json!({ "auths": auths }))
        .map_err(|source| ClusterError::Registry(source.to_string()))?;
    fs::write(path, contents).map_err(|source| ClusterError::io(path, source))?;
    #[cfg(unix)]
    {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt as _;

        let permissions = Permissions::from_mode(0o600);
        fs::set_permissions(path, permissions).map_err(|source| ClusterError::io(path, source))?;
    }
    Ok(())
}

pub(super) fn auth_mount(path: &Path) -> Result<MirrorMount, ClusterError> {
    let host_path = fs::canonicalize(path).map_err(|source| ClusterError::io(path, source))?;
    if !host_path.is_file() {
        return Err(ClusterError::Registry(format!(
            "registry auth file {} is not a regular file",
            host_path.display()
        )));
    }
    Ok(MirrorMount {
        host_path,
        container_path: KUBELET_AUTH_FILE.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use url::Url;

    use super::*;

    fn validated(
        upstream: &str,
        endpoint: &str,
        override_path: bool,
        fallback: bool,
    ) -> ValidatedRegistryMirror {
        ValidatedRegistryMirror {
            upstream: upstream.to_owned(),
            endpoint: Url::parse(endpoint).expect("endpoint"),
            override_path,
            fallback,
        }
    }

    #[test]
    fn generated_auth_file_uses_upstream_hosts() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("auth.json");
        let mirrors = [
            validated(
                "docker.io",
                "https://registry.example.com/v2/docker.io",
                true,
                false,
            ),
            validated(
                "ghcr.io",
                "https://registry.example.com/v2/ghcr.io",
                true,
                false,
            ),
        ];

        write_auth_file(&path, &mirrors, "user", "password").expect("auth file");
        let contents: Value =
            serde_json::from_slice(&fs::read(&path).expect("read")).expect("json");
        let auths = contents["auths"].as_object().expect("auths");
        for host in [
            "docker.io",
            "registry-1.docker.io",
            "index.docker.io",
            "ghcr.io",
            "registry.example.com",
        ] {
            assert!(auths.contains_key(host), "missing {host}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&path).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn uppercase_upstreams_are_normalized_in_generated_auth_file() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("auth.json");
        let raw = [astrarium_suite::manifest::RegistryMirror {
            upstream: "DOCKER.IO".to_owned(),
            endpoint: "http://registry".to_owned(),
            override_path: false,
            fallback: false,
        }];
        let mirrors = super::super::validate::validate_registry_mirrors(&raw, None)
            .expect("validated mirrors");
        write_auth_file(&path, &mirrors, "user", "password").expect("auth file");
        let contents: Value =
            serde_json::from_slice(&fs::read(&path).expect("read")).expect("json");
        let auths = contents["auths"].as_object().expect("auths");
        for host in [
            "docker.io",
            "registry-1.docker.io",
            "index.docker.io",
            "registry",
        ] {
            assert!(auths.contains_key(host), "missing {host}");
        }
        assert!(!auths.contains_key("DOCKER.IO"));
    }

    #[test]
    fn docker_hub_alias_upstream_generates_alias_auth_entries() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("auth.json");
        let raw = [astrarium_suite::manifest::RegistryMirror {
            upstream: "registry-1.docker.io".to_owned(),
            endpoint: "http://registry".to_owned(),
            override_path: false,
            fallback: false,
        }];
        let mirrors = super::super::validate::validate_registry_mirrors(&raw, None)
            .expect("validated mirrors");
        write_auth_file(&path, &mirrors, "user", "password").expect("auth file");
        let contents: Value =
            serde_json::from_slice(&fs::read(&path).expect("read")).expect("json");
        let auths = contents["auths"].as_object().expect("auths");
        for host in [
            "docker.io",
            "registry-1.docker.io",
            "index.docker.io",
            "registry",
        ] {
            assert!(auths.contains_key(host), "missing {host}");
        }
    }

    #[test]
    fn auth_file_mounts_at_the_kubelet_config_path() {
        let directory = tempfile::tempdir().expect("tempdir");
        let auth = directory.path().join("config.json");
        fs::write(&auth, "{\"auths\":{}}").expect("auth file");

        let mount = auth_mount(&auth).expect("auth mount");
        assert_eq!(mount.container_path, "/var/lib/kubelet/config.json");
        assert_eq!(
            mount.host_path,
            auth.canonicalize().expect("canonical auth")
        );
    }
}
