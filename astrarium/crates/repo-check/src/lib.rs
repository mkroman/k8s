//! Offline repository validation for the home-lab Kubernetes `GitOps` repository.
//!
//! The crate currently implements Layer 1 offline checks that do not need a
//! cluster: plain YAML linting with `yamllint`, Kustomize builds validated with
//! `kubeconform`, Helm chart/catalogue profile rendering validated with
//! `kubeconform`, and strict chart-local e2e metadata validation from
//! `<source>/<e2e_file>` files including dormant `**/tests/e2e.yaml` files.
//! Cross-resource policies, chart cases, the cluster-backed dry-run layer and
//! CI wiring are deferred follow-ups.
//!
//! The crate exposes the validation stages and report model so integration
//! tests can exercise them directly. The binary is a thin `clap` and `miette`
//! wrapper around [`check`] and [`schema`] (`schema apps-values` and
//! `schema e2e`).
//!
//! Module files follow the `foo.rs` + `foo/` layout. A `foo/mod.rs` file is
//! never used in this workspace.

pub mod catalog;
pub mod check;
pub mod cli;
mod command;
pub mod config;
pub mod helm;
pub mod kustomize;
pub mod paths;
pub mod report;
pub mod schema;
pub mod tools;
pub mod worktree;
pub mod yaml;
