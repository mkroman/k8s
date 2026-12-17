//! Process-wide state shared by the command implementations.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use miette::Result;
use revendor_core::RepositoryId;
use revendor_core::catalog::{Catalog, Component};
use revendor_core::lock::Lock;
use revendor_core::path;
use revendor_fetch::{
    CacheHandle, DiskStore, ImmutableCache, SourceClient, SourceError, SourceRegistry,
};
use revendor_github::Client;

use crate::cli::Cli;

/// Loaded catalog, upstream clients, and repository root.
pub(crate) struct Context {
    /// Repository root.
    pub(crate) root: PathBuf,
    /// Parsed and validated catalog.
    pub(crate) catalog: Catalog,
    /// GitHub token, when one was discovered.
    pub(crate) token: Option<String>,
    /// GitHub client used for publishing and GitHub-specific operations.
    pub(crate) client: Client,
    /// Source clients backed by the configured cache.
    sources: SourceRegistry,
    /// Source clients that always read upstream, used by `verify`.
    uncached_sources: SourceRegistry,
    /// Commit the change set is planned against, when given on the command line.
    pub(crate) base: Option<String>,
}

impl Context {
    /// Loads the catalog and builds the upstream clients.
    pub(crate) fn load(cli: &Cli) -> Result<Self> {
        use miette::IntoDiagnostic as _;

        let catalog = Catalog::load(&cli.repo_root, &cli.catalog).into_diagnostic()?;
        let token = revendor_github::discover_token();
        let cache = cache_handle(cli)?;
        let client = Client::try_new(token.clone(), cache).into_diagnostic()?;
        let uncached = client.with_cache(CacheHandle::disabled());
        let mut sources = SourceRegistry::new();
        sources.insert(github_source(client.clone()));
        let mut uncached_sources = SourceRegistry::new();
        uncached_sources.insert(github_source(uncached));
        Ok(Self {
            root: cli.repo_root.clone(),
            catalog,
            token,
            client,
            sources,
            uncached_sources,
            base: cli.base.clone(),
        })
    }

    /// Builds the vendor-neutral repository identity for a component.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError::Other`] when the catalog's repository locator is
    /// not valid for its platform.
    pub(crate) fn repository(component: &Component) -> Result<RepositoryId, SourceError> {
        RepositoryId::try_new(component.platform, component.repository.clone())
            .map_err(|error| SourceError::Other(format!("component {}: {error}", component.name)))
    }

    /// Returns the cached source client for a component's platform.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError`] when the component's repository identity is
    /// invalid or no client is registered for its platform.
    pub(crate) fn source(
        &self,
        component: &Component,
    ) -> Result<Arc<dyn SourceClient>, SourceError> {
        Self::source_from(&self.sources, component)
    }

    /// Returns a source client that always reads upstream, bypassing the cache.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError`] when the component's repository identity is
    /// invalid or no client is registered for its platform.
    pub(crate) fn uncached_source(
        &self,
        component: &Component,
    ) -> Result<Arc<dyn SourceClient>, SourceError> {
        Self::source_from(&self.uncached_sources, component)
    }

    fn source_from(
        sources: &SourceRegistry,
        component: &Component,
    ) -> Result<Arc<dyn SourceClient>, SourceError> {
        sources.client(&Self::repository(component)?)
    }

    /// Looks up a catalog component by name.
    pub(crate) fn component(&self, name: &str) -> Result<&Component> {
        self.catalog
            .component(name)
            .ok_or_else(|| miette::miette!("unknown component {name:?}"))
    }

    /// Returns the planning base commit, defaulting to the local `HEAD`.
    pub(crate) fn base(&self) -> Result<String> {
        if let Some(base) = &self.base {
            return Ok(base.clone());
        }
        let output = Command::new("git")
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
    pub(crate) fn lock(&self, name: &str) -> Result<Option<Lock>> {
        use miette::IntoDiagnostic as _;

        let relative = Lock::path_for(&self.catalog.settings.lock_dir, name);
        let path = path::safe_join(&self.root, &relative).into_diagnostic()?;
        if !path.exists() {
            return Ok(None);
        }
        Ok(Some(Lock::load(&path, name).into_diagnostic()?))
    }
}

/// Builds the cache handle selected by the command line.
///
/// `--no-cache` wins over `--cache-dir`: the persistent store is not opened at
/// all when caching is explicitly disabled.
fn cache_handle(cli: &Cli) -> Result<CacheHandle> {
    use miette::IntoDiagnostic as _;

    if cli.no_cache {
        return Ok(CacheHandle::disabled());
    }
    let Some(path) = &cli.cache_dir else {
        return Ok(CacheHandle::enabled(Arc::new(ImmutableCache::new())));
    };
    let store = DiskStore::try_new(path).into_diagnostic()?;
    Ok(CacheHandle::enabled(Arc::new(
        ImmutableCache::new().with_persistent(Arc::new(store)),
    )))
}

/// Wraps the GitHub client as a platform source client.
fn github_source(client: Client) -> Arc<dyn SourceClient> {
    Arc::new(client)
}
