//! Generated containerd mirror configuration.
//!
//! Every registry mirror becomes a `hosts.toml` file under the run's working
//! directory and is bind-mounted into each node. Docker Hub additionally gets
//! a `registry-1.docker.io` alias directory. Endpoint validation and rendering
//! of the per-mirror directories and `hosts.toml` contents live in `hosts`.
//! Node authentication lives in `auth`.

mod hosts;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use astrarium_suite::manifest::RegistryMirror;

use super::auth::{AUTH_FILE_ENV, AUTH_PASSWORD_ENV, AUTH_USER_ENV, auth_mount, write_auth_file};
use crate::cluster::ClusterError;

pub(super) use hosts::endpoint_host;

/// The directory containerd reads per-registry host configuration from.
const CERTIFICATE_DIRECTORY: &str = "/etc/containerd/certs.d";

/// A generated `hosts.toml` file and its bind-mount destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MirrorMount {
    /// The file on the host.
    pub host_path: PathBuf,
    /// The file in the kind node.
    pub container_path: String,
}

/// Writes the registry layout and returns the files to mount into the nodes.
pub(crate) fn prepare(
    work_dir: &Path,
    host: &str,
    mirrors: &[RegistryMirror],
) -> Result<Vec<MirrorMount>, ClusterError> {
    let directory = work_dir.join("registry");
    fs::create_dir_all(&directory).map_err(|source| ClusterError::io(&directory, source))?;

    let mut files = BTreeMap::<String, (PathBuf, String)>::new();
    for mirror in mirrors {
        let (directories, contents) = hosts::render(mirror, host)?;

        for name in directories {
            if files.contains_key(&name) {
                return Err(ClusterError::Registry(format!(
                    "duplicate registry mirror for {name}"
                )));
            }
            let path = directory.join(&name).join("hosts.toml");
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|source| ClusterError::io(parent, source))?;
            }
            fs::write(&path, &contents).map_err(|source| ClusterError::io(&path, source))?;
            files.insert(name, (path, contents.clone()));
        }
    }

    let mut mounts: Vec<MirrorMount> = files
        .into_iter()
        .map(|(name, (host_path, _))| MirrorMount {
            host_path,
            container_path: format!("{CERTIFICATE_DIRECTORY}/{name}/hosts.toml"),
        })
        .collect();

    if let Some(value) = env::var_os(AUTH_FILE_ENV).filter(|value| !value.is_empty()) {
        mounts.push(auth_mount(Path::new(&value))?);
    } else {
        let user = env::var(AUTH_USER_ENV)
            .ok()
            .filter(|value| !value.is_empty());
        let password = env::var(AUTH_PASSWORD_ENV)
            .ok()
            .filter(|value| !value.is_empty());
        match (user, password) {
            (Some(user), Some(password)) => {
                let path = directory.join("auth.json");
                write_auth_file(&path, mirrors, &user, &password)?;
                mounts.push(auth_mount(&path)?);
            }
            (None, None) => {}
            _ => {
                return Err(ClusterError::Registry(format!(
                    "{AUTH_USER_ENV} and {AUTH_PASSWORD_ENV} must be set together"
                )));
            }
        }
    }

    Ok(mounts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mirror(upstream: &str, endpoint: &str) -> RegistryMirror {
        RegistryMirror {
            upstream: upstream.to_owned(),
            endpoint: endpoint.to_owned(),
            override_path: false,
            fallback: true,
        }
    }

    #[test]
    fn docker_hub_creates_both_alias_directories() {
        let directory = tempfile::tempdir().expect("tempdir");
        let mounts = prepare(
            directory.path(),
            "192.0.2.10",
            &[
                mirror("docker.io", "http://{host}:5000"),
                mirror("ghcr.io", "http://{host}:5002"),
            ],
        )
        .expect("registry prepared");

        let names: Vec<&str> = mounts
            .iter()
            .map(|mount| mount.container_path.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "/etc/containerd/certs.d/docker.io/hosts.toml",
                "/etc/containerd/certs.d/ghcr.io/hosts.toml",
                "/etc/containerd/certs.d/registry-1.docker.io/hosts.toml",
            ]
        );

        let docker = fs::read_to_string(directory.path().join("registry/docker.io/hosts.toml"))
            .expect("docker hosts.toml");
        assert_eq!(
            docker,
            "server = \"https://registry-1.docker.io\"\n\n[host.\"http://192.0.2.10:5000\"]\n  capabilities = [\"pull\", \"resolve\"]\n"
        );

        let hub_alias = fs::read_to_string(
            directory
                .path()
                .join("registry/registry-1.docker.io/hosts.toml"),
        )
        .expect("hub alias hosts.toml");
        assert_eq!(hub_alias, docker);
    }

    #[test]
    fn path_prefix_mirrors_can_override_the_api_root() {
        let directory = tempfile::tempdir().expect("tempdir");
        prepare(
            directory.path(),
            "192.0.2.10",
            &[RegistryMirror {
                upstream: "docker.io".to_owned(),
                endpoint: "https://registry.example.com/v2/docker.io".to_owned(),
                override_path: true,
                fallback: true,
            }],
        )
        .expect("registry prepared");

        let docker = fs::read_to_string(directory.path().join("registry/docker.io/hosts.toml"))
            .expect("docker hosts.toml");
        assert!(docker.contains("[host.\"https://registry.example.com/v2/docker.io\"]"));
        assert!(docker.contains("override_path = true"));
    }

    #[test]
    fn disabling_fallback_omits_the_upstream_server() {
        let directory = tempfile::tempdir().expect("tempdir");
        prepare(
            directory.path(),
            "192.0.2.10",
            &[RegistryMirror {
                upstream: "docker.io".to_owned(),
                endpoint: "https://registry.example.com/v2/docker.io".to_owned(),
                override_path: true,
                fallback: false,
            }],
        )
        .expect("registry prepared");

        let docker = fs::read_to_string(directory.path().join("registry/docker.io/hosts.toml"))
            .expect("docker hosts.toml");
        assert!(!docker.contains("server ="));
        assert!(docker.contains("override_path = true"));
    }

    #[test]
    fn duplicate_mirrors_are_rejected() {
        let directory = tempfile::tempdir().expect("tempdir");
        let error = prepare(
            directory.path(),
            "192.0.2.10",
            &[
                mirror("docker.io", "http://{host}:5000"),
                mirror("docker.io", "http://{host}:5001"),
            ],
        )
        .expect_err("duplicate");
        assert!(matches!(error, ClusterError::Registry(_)));
    }

    #[test]
    fn mirror_endpoints_require_a_scheme() {
        let directory = tempfile::tempdir().expect("tempdir");
        let error = prepare(
            directory.path(),
            "192.0.2.10",
            &[mirror("quay.io", "{host}:5001")],
        )
        .expect_err("missing scheme");
        assert!(matches!(error, ClusterError::Registry(_)));
    }
}
