//! `astrarium cluster`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use astrarium_kube::cluster;
use astrarium_kube::cluster::{ClusterOptions, ClusterOverrides, KindCluster};
use astrarium_suite::ClusterName;
use astrarium_suite::manifest::{ClusterProvider, Manifest};
use astrarium_toolchain::command::RealCommandRunner;
use miette::{IntoDiagnostic, Result, miette};

use crate::cli::{ClusterArgs, ClusterCommand};

use crate::commands;

/// Runs a cluster subcommand.
pub(crate) async fn run(manifest: Option<&Manifest>, args: &ClusterArgs) -> Result<()> {
    let cluster = KindCluster::new(RealCommandRunner);

    match &args.command {
        ClusterCommand::Create {
            name,
            kubeconfig,
            reuse,
            node_image,
            ..
        } => {
            let manifest = commands::require_manifest(manifest, "cluster create")?;
            if manifest.cluster.provider == ClusterProvider::Existing {
                return Err(miette!(
                    "cluster.provider is \"existing\"; there is no kind cluster to create"
                ));
            }

            let overrides = ClusterOverrides {
                name: name
                    .as_deref()
                    .map(ClusterName::new)
                    .transpose()
                    .into_diagnostic()?,
                kubeconfig: kubeconfig_override(kubeconfig.as_deref()),
                node_image: node_image.clone(),
                reuse: Some(*reuse || manifest.cluster.reuse),
            };
            let options = ClusterOptions::from_manifest(manifest, overrides).into_diagnostic()?;

            let handle = cluster.create_cluster(options).await.into_diagnostic()?;
            if handle.created {
                println!("Created kind cluster {}", handle.name);
            } else {
                println!("Reused kind cluster {}", handle.name);
            }
            println!("  kubeconfig: {}", handle.kubeconfig.display());
            println!("  work dir:   {}", handle.work_dir.display());
            if manifest.registry.enabled && !manifest.registry.mirrors.is_empty() {
                println!(
                    "  registry:   {} (mounted into the nodes)",
                    handle.work_dir.join("registry").display()
                );
            }
            println!(
                "The cluster is left running; delete it with `astrarium cluster delete {}`",
                handle.name
            );
        }
        ClusterCommand::Delete { name, .. } => {
            let name = ClusterName::new(name.clone()).into_diagnostic()?;
            if !cluster::is_owned_cluster_name(&name) {
                return Err(miette!(
                    "refusing to delete cluster {:?}: Astrarium only deletes clusters named \"astrarium\" or prefixed with \"astrarium-\"",
                    name.as_str()
                ));
            }
            cluster.delete_cluster(&name).await.into_diagnostic()?;
            println!("Deleted kind cluster {name}");
        }
        ClusterCommand::List { .. } => {
            let clusters = cluster.list_clusters().await.into_diagnostic()?;
            if clusters.is_empty() {
                println!("No kind clusters");
            } else {
                for cluster in clusters {
                    if cluster::is_owned_cluster_name(&cluster) {
                        println!("{cluster} (owned by Astrarium)");
                    } else {
                        println!("{cluster}");
                    }
                }
            }
        }
    }
    Ok(())
}

fn kubeconfig_override(explicit: Option<&Path>) -> Option<PathBuf> {
    let environment = std::env::var_os("KUBECONFIG");
    choose_kubeconfig(explicit, environment.as_deref())
}

fn choose_kubeconfig(explicit: Option<&Path>, environment: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.to_path_buf());
    }
    environment.and_then(|environment| std::env::split_paths(environment).next())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    fn os(value: &str) -> OsString {
        OsString::from(value)
    }

    #[test]
    fn explicit_kubeconfig_wins() {
        let path = choose_kubeconfig(
            Some(Path::new("/tmp/explicit")),
            Some(&os("/tmp/environment")),
        );
        assert_eq!(path.as_deref(), Some(Path::new("/tmp/explicit")));
    }

    #[test]
    fn kubeconfig_environment_is_used_before_the_manifest() {
        let path = choose_kubeconfig(None, Some(&os("/tmp/first:/tmp/second")));
        assert_eq!(path.as_deref(), Some(Path::new("/tmp/first")));
    }

    #[test]
    fn the_manifest_path_is_the_fallback() {
        let path = choose_kubeconfig(None, None);
        assert_eq!(path, None);
    }
}
