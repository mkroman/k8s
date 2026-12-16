//! Cluster creation options and manifest mapping.

use std::path::PathBuf;

use astrarium_suite::ClusterName;
use astrarium_suite::manifest::{Manifest, ManifestError, RegistryMirror};

/// Options for creating a test cluster.
#[derive(Clone, Debug)]
pub struct ClusterOptions {
    /// The cluster name.
    ///
    /// Astrarium only deletes clusters named `astrarium` or prefixed with
    /// `astrarium-`.
    pub name: ClusterName,
    /// The kind configuration file.
    ///
    /// The file is used as a base: nodes, kubeadm patches and other settings are
    /// preserved, and Astrarium adds the containerd settings and registry
    /// mounts it needs.
    pub kind_config: Option<PathBuf>,
    /// Where to write the kubeconfig.
    pub kubeconfig: PathBuf,
    /// A kind node image override.
    pub node_image: Option<String>,
    /// Reuse an existing cluster instead of creating one.
    pub reuse: bool,
    /// Mount containerd registry mirrors into the kind nodes.
    pub registry_enabled: bool,
    /// The host address reachable from kind nodes, or `auto`.
    ///
    /// `None` is treated as `auto`. The resolution order is
    /// [`super::resolve_registry_host`].
    pub registry_host: Option<String>,
    /// Registry mirrors to mount as containerd `hosts.toml` files.
    pub mirrors: Vec<RegistryMirror>,
    /// A working directory owned by the run.
    ///
    /// Generated kind configuration and `hosts.toml` files are written here.
    /// The directory must outlive the cluster: kind bind-mounts the
    /// `hosts.toml` files into the nodes and containerd reads them when it
    /// pulls an image.
    pub work_dir: PathBuf,
}

/// Explicit overrides applied when building [`ClusterOptions`] from a manifest.
///
/// Every field is optional so callers only supply the values they want to
/// replace; `None` keeps the manifest-derived value.
#[derive(Clone, Debug, Default)]
pub struct ClusterOverrides {
    /// Override the cluster name from `cluster.name`.
    pub name: Option<ClusterName>,
    /// Override the kubeconfig path from `cluster.kubeconfig`.
    ///
    /// An override is used as-is, including a relative path; it is not resolved
    /// against the manifest root.
    pub kubeconfig: Option<PathBuf>,
    /// Override the kind node image from `cluster.node_image`.
    pub node_image: Option<String>,
    /// Override whether an existing cluster is reused.
    ///
    /// `None` uses `cluster.reuse`.
    pub reuse: Option<bool>,
}

impl ClusterOptions {
    /// Builds cluster options from `manifest`, applying explicit `overrides`.
    ///
    /// The kind configuration and kubeconfig paths are resolved against the
    /// manifest root, and the working directory lives under
    /// `<root>/.astrarium/clusters/<name>`. Registry settings come from the
    /// manifest `[registry]` section.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError`] when the kind configuration path or the
    /// manifest kubeconfig path escapes the project root.
    pub fn from_manifest(
        manifest: &Manifest,
        overrides: ClusterOverrides,
    ) -> Result<Self, ManifestError> {
        let name = overrides
            .name
            .unwrap_or_else(|| manifest.cluster.name.clone());
        let kind_config = manifest
            .cluster
            .kind_config
            .as_ref()
            .map(|path| manifest.resolve_path(path))
            .transpose()?;
        let kubeconfig = match overrides.kubeconfig {
            Some(path) => path,
            None => manifest.resolve_output_path(&manifest.cluster.kubeconfig)?,
        };
        let node_image = overrides
            .node_image
            .or_else(|| manifest.cluster.node_image.clone());
        let reuse = overrides.reuse.unwrap_or(manifest.cluster.reuse);
        let work_dir = manifest
            .project
            .root
            .join(".astrarium/clusters")
            .join(name.as_str());

        Ok(Self {
            name,
            kind_config,
            kubeconfig,
            node_image,
            reuse,
            registry_enabled: manifest.registry.enabled,
            registry_host: Some(manifest.registry.host.clone()),
            mirrors: manifest.registry.mirrors.clone(),
            work_dir,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    const MANIFEST: &str = r#"
[project]
name = "suite"
root = "repo"

[telemetry]
enabled = false

[cluster]
name = "astrarium-suite"
kind_config = "kind.yaml"
kubeconfig = "out/kubeconfig"
node_image = "kindest/node:v1"
reuse = true

[registry]
enabled = true
host = "192.0.2.10"
mirrors = [{ upstream = "docker.io", endpoint = "http://{host}:5000" }]

[[projects]]
name = "demo"
source_repositories = ["*"]
destinations = [{ namespace = "demo" }]

[[namespaces]]
name = "demo"

[[apps]]
name = "demo"
namespace = "demo"
source = "demo"
"#;

    fn manifest(directory: &Path) -> Manifest {
        Manifest::from_toml_str(MANIFEST, directory).expect("manifest")
    }

    fn cluster_name(value: &str) -> ClusterName {
        ClusterName::new(value).expect("valid cluster name")
    }

    fn manifest_with_kind_config(directory: &Path, kind_config: &str) -> Manifest {
        let source = MANIFEST.replace(
            "kind_config = \"kind.yaml\"",
            &format!("kind_config = \"{kind_config}\""),
        );
        Manifest::from_toml_str(&source, directory).expect("manifest")
    }

    #[test]
    fn from_manifest_maps_defaults() {
        let directory = tempfile::tempdir().expect("tempdir");
        let manifest = manifest(directory.path());
        let root = manifest.project.root.clone();

        let options =
            ClusterOptions::from_manifest(&manifest, ClusterOverrides::default()).expect("options");

        assert_eq!(options.name, cluster_name("astrarium-suite"));
        assert_eq!(options.kind_config, Some(root.join("kind.yaml")));
        assert_eq!(options.kubeconfig, root.join("out/kubeconfig"));
        assert_eq!(options.node_image.as_deref(), Some("kindest/node:v1"));
        assert!(options.reuse);
        assert!(options.registry_enabled);
        assert_eq!(options.registry_host.as_deref(), Some("192.0.2.10"));
        assert_eq!(options.mirrors.len(), 1);
        assert_eq!(options.mirrors[0].upstream, "docker.io");
        assert_eq!(
            options.work_dir,
            root.join(".astrarium/clusters/astrarium-suite")
        );
    }

    #[test]
    fn from_manifest_applies_overrides() {
        let directory = tempfile::tempdir().expect("tempdir");
        let manifest = manifest(directory.path());
        let root = manifest.project.root.clone();

        let options = ClusterOptions::from_manifest(
            &manifest,
            ClusterOverrides {
                name: Some(cluster_name("astrarium-custom")),
                kubeconfig: Some(PathBuf::from("custom/kubeconfig")),
                node_image: Some("example.test/kind:v2".to_owned()),
                reuse: Some(false),
            },
        )
        .expect("options");

        assert_eq!(options.name, cluster_name("astrarium-custom"));
        assert_eq!(options.kind_config, Some(root.join("kind.yaml")));
        assert_eq!(options.kubeconfig, PathBuf::from("custom/kubeconfig"));
        assert_eq!(options.node_image.as_deref(), Some("example.test/kind:v2"));
        assert!(!options.reuse);
        assert_eq!(
            options.work_dir,
            root.join(".astrarium/clusters/astrarium-custom")
        );
    }

    #[test]
    fn from_manifest_rejects_escaping_kind_config() {
        let directory = tempfile::tempdir().expect("tempdir");
        let manifest = manifest_with_kind_config(directory.path(), "../outside.yaml");

        let error = ClusterOptions::from_manifest(&manifest, ClusterOverrides::default())
            .expect_err("escaping kind config rejected");

        assert!(matches!(error, ManifestError::PathEscape { .. }));
    }

    #[test]
    fn from_manifest_rejects_escaping_kubeconfig_without_override() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = MANIFEST.replace(
            "kubeconfig = \"out/kubeconfig\"",
            "kubeconfig = \"../outside-kubeconfig\"",
        );
        let manifest = Manifest::from_toml_str(&source, directory.path()).expect("manifest");

        let error = ClusterOptions::from_manifest(&manifest, ClusterOverrides::default())
            .expect_err("escaping kubeconfig rejected");
        assert!(matches!(error, ManifestError::PathEscape { .. }));

        let options = ClusterOptions::from_manifest(
            &manifest,
            ClusterOverrides {
                kubeconfig: Some(PathBuf::from("/tmp/kubeconfig")),
                ..ClusterOverrides::default()
            },
        )
        .expect("override bypasses manifest kubeconfig");
        assert_eq!(options.kubeconfig, PathBuf::from("/tmp/kubeconfig"));
    }
}
