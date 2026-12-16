//! Conversion of production namespaces into native namespace specs.

use std::collections::BTreeMap;

use super::super::CatalogError;
use super::super::model::CatalogNamespace;
use crate::NamespaceName;
use crate::manifest::NamespaceSpec;

pub(in crate::manifest::catalog) fn namespace_spec(
    name: &str,
    catalog: Option<&CatalogNamespace>,
) -> Result<NamespaceSpec, CatalogError> {
    let (labels, annotations) = catalog.map_or_else(
        || (BTreeMap::new(), BTreeMap::new()),
        |namespace| (namespace.labels.clone(), namespace.annotations.clone()),
    );
    Ok(NamespaceSpec {
        name: NamespaceName::new(name)?,
        labels,
        annotations,
    })
}
