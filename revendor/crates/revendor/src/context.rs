//! Process-wide state shared by the command implementations.

use std::path::PathBuf;

use miette::IntoDiagnostic as _;
use revendor_core::catalog::{Catalog, Component};
use revendor_core::lock::Lock;
use revendor_core::path::safe_join;
use revendor_github::Client;

use crate::cli::Cli;

/// Loaded catalog, GitHub client, and repository root.
pub(crate) struct Context {
    /// Repository root.
    pub(crate) root: PathBuf,
    /// Parsed and validated catalog.
    pub(crate) catalog: Catalog,
    /// GitHub token, when one was discovered.
    pub(crate) token: Option<String>,
    /// GitHub client built from the token.
    pub(crate) client: Client,
    /// Commit the change set is planned against, when given on the command line.
    pub(crate) base: Option<String>,
}

impl Context {
    /// Loads the catalog and builds a GitHub client.
    pub(crate) fn load(cli: &Cli) -> miette::Result<Self> {
        let catalog = Catalog::load(&cli.repo_root, &cli.catalog).into_diagnostic()?;
        let token = revendor_github::discover_token();
        let client = Client::new(token.clone()).into_diagnostic()?;
        Ok(Self {
            root: cli.repo_root.clone(),
            catalog,
            token,
            client,
            base: cli.base.clone(),
        })
    }

    /// Looks up a catalog component by name.
    pub(crate) fn component(&self, name: &str) -> miette::Result<&Component> {
        self.catalog
            .component(name)
            .ok_or_else(|| miette::miette!("unknown component {name:?}"))
    }

    /// Returns the planning base commit, defaulting to the local `HEAD`.
    pub(crate) fn base(&self) -> miette::Result<String> {
        if let Some(base) = &self.base {
            return Ok(base.clone());
        }
        let output = std::process::Command::new("git")
            .args(["-C", &self.root.to_string_lossy(), "rev-parse", "HEAD"])
            .output()
            .map_err(|error| miette::miette!("failed to run git: {error}"))?;
        if !output.status.success() {
            return Err(miette::miette!(
                "git rev-parse HEAD failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    /// Loads a component's lock, when it has one.
    pub(crate) fn lock(&self, name: &str) -> miette::Result<Option<Lock>> {
        let relative = Lock::path_for(&self.catalog.settings.lock_dir, name);
        let path = safe_join(&self.root, &relative).into_diagnostic()?;
        if !path.exists() {
            return Ok(None);
        }
        Ok(Some(Lock::load(&path, name).into_diagnostic()?))
    }
}
