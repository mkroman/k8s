//! The renderer abstraction and the production renderer set.

use std::sync::Arc;

use astrarium_suite::BoxFuture;
use astrarium_suite::manifest::RendererKind;
use astrarium_toolchain::command::CommandRunner;

use crate::error::RenderError;
use crate::helm::{HelmHome, HelmRenderer, RetryPolicy};
use crate::kustomize::KustomizeRenderer;
use crate::rendered::RenderedApp;
use crate::request::RenderRequest;

/// Renders one app into a packaged chart.
pub trait ChartRenderer: Send + Sync {
    /// Renders and packages an app.
    fn render(&self, request: RenderRequest) -> BoxFuture<'_, Result<RenderedApp, RenderError>>;
}

/// The production renderer set: Helm charts and Kustomize wrapper charts.
#[derive(Debug)]
pub struct Renderers {
    helm: HelmRenderer,
    kustomize: KustomizeRenderer,
}

impl Renderers {
    /// Creates a renderer set that uses the ambient Helm configuration.
    #[must_use]
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            helm: HelmRenderer::new(Arc::clone(&runner)),
            kustomize: KustomizeRenderer::new(runner),
        }
    }

    /// Isolates Helm repositories and caches in `home`.
    #[must_use]
    pub fn with_helm_home(mut self, home: HelmHome) -> Self {
        self.helm = self.helm.with_home(home);
        self
    }

    /// Replaces the retry policy used for Helm repository registration and
    /// `helm dependency build`.
    #[must_use]
    pub fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.helm = self.helm.with_retry_policy(policy);
        self
    }
}

impl ChartRenderer for Renderers {
    fn render(&self, request: RenderRequest) -> BoxFuture<'_, Result<RenderedApp, RenderError>> {
        Box::pin(async move {
            match request.renderer {
                RendererKind::Helm => self.helm.render(request).await,
                RendererKind::Kustomize => self.kustomize.render(request).await,
            }
        })
    }
}
