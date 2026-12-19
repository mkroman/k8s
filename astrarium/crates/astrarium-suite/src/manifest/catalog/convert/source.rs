//! Resolution of application source paths, renderers and value files.

use std::path::{Path, PathBuf};

use super::super::CatalogError;
use super::super::model::CatalogApplication;
use crate::manifest;
use crate::manifest::RendererKind;

/// The resolved source directory, renderer, value files and watch paths for an
/// application.
pub(super) struct ResolvedSource {
    /// Repository-relative source directory, preferring a kind overlay.
    pub(super) source: PathBuf,
    /// Renderer inferred from the source directory.
    pub(super) renderer: RendererKind,
    /// Value files in load order, including the kind values file if present.
    pub(super) values: Vec<PathBuf>,
    /// Paths whose changes affect the rendered application.
    pub(super) watch: Vec<PathBuf>,
}

/// Returns the catalog-declared Helm value files in merge order.
pub(super) fn catalog_values(application: &CatalogApplication) -> Vec<PathBuf> {
    application
        .source
        .helm
        .as_ref()
        .map_or_else(Vec::new, |helm| {
            helm.value_files
                .iter()
                .map(|path| manifest::normalize_lexically(path))
                .collect()
        })
}

pub(super) fn resolve_source(
    root: &Path,
    application: &CatalogApplication,
    app: &str,
) -> Result<ResolvedSource, CatalogError> {
    let relative = manifest::normalize_lexically(Path::new(&application.source.path));
    let source = kind_source(root, &relative, app)?;
    let source_path = root.join(&source);
    let renderer = if source_path.join("Chart.yaml").is_file() {
        RendererKind::Helm
    } else if manifest::is_kustomization_dir(&source_path) {
        RendererKind::Kustomize
    } else {
        return Err(CatalogError::UnknownRenderer {
            app: app.to_owned(),
            path: source,
        });
    };

    let mut values = catalog_values(application);
    if renderer == RendererKind::Helm {
        let kind_values = PathBuf::from("values-kind.yaml");
        if source_path.join(&kind_values).is_file() && !values.contains(&kind_values) {
            values.push(kind_values);
        }
    }

    let watch = if source == relative {
        Vec::new()
    } else {
        vec![relative]
    };

    Ok(ResolvedSource {
        source,
        renderer,
        values,
        watch,
    })
}

fn kind_source(root: &Path, path: &Path, app: &str) -> Result<PathBuf, CatalogError> {
    if path.is_absolute() || path.as_os_str().is_empty() {
        return Err(CatalogError::PathEscape {
            path: path.to_path_buf(),
        });
    }
    let absolute = manifest::normalize_lexically(&root.join(path));
    if !absolute.starts_with(root) {
        return Err(CatalogError::PathEscape {
            path: path.to_path_buf(),
        });
    }
    if !absolute.is_dir() {
        return Err(CatalogError::MissingSource {
            app: app.to_owned(),
            path: path.to_path_buf(),
        });
    }

    manifest::kind_overlay(&root.join(path)).map_or_else(
        || Ok(path.to_path_buf()),
        |overlay| {
            let relative = overlay.strip_prefix(root).map_or_else(
                |_| manifest::normalize_lexically(&path.join("overlays/kind")),
                Path::to_path_buf,
            );
            Ok(relative)
        },
    )
}
