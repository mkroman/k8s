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

use astrarium_suite::manifest::RegistryMirror;

use super::mirror as mirror_config;
use super::mirror::{MirrorMount, normalize_upstream};
use crate::cluster::ClusterError;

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

fn auth_hosts(mirrors: &[RegistryMirror]) -> Result<BTreeSet<String>, ClusterError> {
    let mut hosts = BTreeSet::new();
    for mirror in mirrors {
        let upstream = mirror.upstream.trim();
        if !upstream.is_empty() {
            let normalized = normalize_upstream(upstream)?;
            hosts.insert(normalized.clone());
            if normalized == "docker.io" {
                hosts.insert("registry-1.docker.io".to_owned());
                hosts.insert("index.docker.io".to_owned());
            }
        }
        if let Some(host) = mirror_config::endpoint_host(&mirror.endpoint) {
            hosts.insert(host);
        }
    }
    Ok(hosts)
}

pub(super) fn write_auth_file(
    path: &Path,
    mirrors: &[RegistryMirror],
    user: &str,
    password: &str,
) -> Result<(), ClusterError> {
    use base64::Engine as _;

    let encoded = STANDARD.encode(format!("{user}:{password}"));
    let auths: BTreeMap<String, Value> = auth_hosts(mirrors)?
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
    use super::*;

    #[test]
    fn generated_auth_file_uses_upstream_hosts() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("auth.json");
        let mirrors = [
            RegistryMirror {
                upstream: "docker.io".to_owned(),
                endpoint: "https://registry.example.com/v2/docker.io".to_owned(),
                override_path: true,
                fallback: false,
            },
            RegistryMirror {
                upstream: "ghcr.io".to_owned(),
                endpoint: "https://registry.example.com/v2/ghcr.io".to_owned(),
                override_path: true,
                fallback: false,
            },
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
        let mirrors = [RegistryMirror {
            upstream: "DOCKER.IO".to_owned(),
            endpoint: "http://registry".to_owned(),
            override_path: false,
            fallback: false,
        }];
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
