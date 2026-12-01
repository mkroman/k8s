//! Application dependency ordering and depth.

use std::collections::HashMap;

use super::{Manifest, ManifestError};
use crate::types::AppName;

impl Manifest {
    /// Returns the selected apps and their transitive prerequisites in
    /// dependency order (prerequisites first).
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError::Unknown`] for an undeclared app and
    /// [`ManifestError::Cycle`] for a cycle.
    pub fn dependency_order(&self, selected: &[AppName]) -> Result<Vec<AppName>, ManifestError> {
        let mut memo = HashMap::new();
        let mut stack = Vec::new();
        let mut order = Vec::new();

        for name in selected {
            self.resolve(name, &mut memo, &mut stack, &mut order)?;
        }
        Ok(order)
    }

    /// Returns the dependency depth of an app, used to derive sync waves.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError`] when the app or one of its dependencies is
    /// unknown or part of a cycle.
    pub fn depth(&self, name: &AppName) -> Result<u32, ManifestError> {
        let mut memo = HashMap::new();
        self.resolve(name, &mut memo, &mut Vec::new(), &mut Vec::new())
    }

    /// Resolves the dependency depth of `name`, appending it to `order` after
    /// its prerequisites.
    ///
    /// `memo` holds the depths of fully resolved apps, `stack` the apps on the
    /// current path and `order` the post-order traversal. A memo hit returns
    /// the recorded depth, so an app already present in `order` is not
    /// appended a second time.
    fn resolve(
        &self,
        name: &AppName,
        memo: &mut HashMap<AppName, u32>,
        stack: &mut Vec<AppName>,
        order: &mut Vec<AppName>,
    ) -> Result<u32, ManifestError> {
        if let Some(depth) = memo.get(name) {
            return Ok(*depth);
        }
        if let Some(cycle_start) = stack.iter().position(|entry| entry == name) {
            let mut cycle = stack[cycle_start..]
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>();
            cycle.push(name.to_string());
            return Err(ManifestError::Cycle {
                path: cycle.join(" -> "),
            });
        }

        let app = self
            .app(name.as_str())
            .ok_or_else(|| ManifestError::Unknown {
                kind: "app",
                name: name.to_string(),
                context: "dependency graph".to_owned(),
            })?;

        stack.push(name.clone());
        let mut depth = 0;
        for requirement in &app.requires {
            depth = depth.max(self.resolve(requirement, memo, stack, order)? + 1);
        }
        stack.pop();

        memo.insert(name.clone(), depth);
        order.push(name.clone());
        Ok(depth)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::base_manifest;
    use super::super::{Manifest, ManifestError};
    use crate::types::AppName;

    #[test]
    fn rejects_cycles() {
        let dir = tempfile::tempdir().unwrap();
        let source = base_manifest(
            r#"
[[apps]]
name = "beta"
namespace = "alpha"
source = "beta"
requires = ["alpha"]

[[apps]]
name = "gamma"
namespace = "alpha"
source = "gamma"
requires = ["beta"]

[[apps]]
name = "alpha"
namespace = "alpha"
source = "alpha"
requires = ["gamma"]
"#,
        );
        // Replace the original alpha with the cyclic definition.
        let source = source.replacen(
            "[[apps]]\nname = \"alpha\"\nnamespace = \"alpha\"\nsource = \"alpha\"\n",
            "",
            1,
        );
        let error = Manifest::from_toml_str(&source, dir.path()).unwrap_err();
        assert!(matches!(error, ManifestError::Cycle { .. }), "{error:?}");
    }

    #[test]
    fn detects_dependency_order_and_depth() {
        let dir = tempfile::tempdir().unwrap();
        let source = base_manifest(
            r#"
[[apps]]
name = "beta"
namespace = "alpha"
source = "beta"
requires = ["alpha"]

[[apps]]
name = "gamma"
namespace = "alpha"
source = "gamma"
requires = ["beta"]
"#,
        );
        let manifest = Manifest::from_toml_str(&source, dir.path()).unwrap();
        let order = manifest
            .dependency_order(&[AppName::new("gamma").unwrap()])
            .unwrap();
        assert_eq!(
            order.iter().map(AppName::as_str).collect::<Vec<_>>(),
            vec!["alpha", "beta", "gamma"]
        );
        assert_eq!(manifest.depth(&AppName::new("gamma").unwrap()).unwrap(), 2);
    }

    #[test]
    fn orders_shared_prerequisites_once() {
        let dir = tempfile::tempdir().unwrap();
        let source = base_manifest(
            r#"
[[apps]]
name = "beta"
namespace = "alpha"
source = "beta"
requires = ["alpha"]

[[apps]]
name = "gamma"
namespace = "alpha"
source = "gamma"
requires = ["alpha"]

[[apps]]
name = "delta"
namespace = "alpha"
project = "alpha"
source = "delta"
requires = ["beta", "gamma"]
"#,
        );
        let manifest = Manifest::from_toml_str(&source, dir.path()).unwrap();
        let order = manifest
            .dependency_order(&[AppName::new("delta").unwrap()])
            .unwrap();
        assert_eq!(
            order.iter().map(AppName::as_str).collect::<Vec<_>>(),
            vec!["alpha", "beta", "gamma", "delta"]
        );
        assert_eq!(manifest.depth(&AppName::new("delta").unwrap()).unwrap(), 2);
    }

    #[test]
    fn orders_shared_prerequisites_once_across_selections() {
        let dir = tempfile::tempdir().unwrap();
        let source = base_manifest(
            r#"
[[apps]]
name = "beta"
namespace = "alpha"
source = "beta"
requires = ["alpha"]

[[apps]]
name = "gamma"
namespace = "alpha"
source = "gamma"
requires = ["alpha"]
"#,
        );
        let manifest = Manifest::from_toml_str(&source, dir.path()).unwrap();
        let order = manifest
            .dependency_order(&[
                AppName::new("beta").unwrap(),
                AppName::new("gamma").unwrap(),
            ])
            .unwrap();
        assert_eq!(
            order.iter().map(AppName::as_str).collect::<Vec<_>>(),
            vec!["alpha", "beta", "gamma"]
        );
    }

    #[test]
    fn depth_counts_a_deep_chain() {
        let dir = tempfile::tempdir().unwrap();
        let source = base_manifest(
            r#"
[[apps]]
name = "beta"
namespace = "alpha"
source = "beta"
requires = ["alpha"]

[[apps]]
name = "gamma"
namespace = "alpha"
source = "gamma"
requires = ["beta"]

[[apps]]
name = "delta"
namespace = "alpha"
project = "alpha"
source = "delta"
requires = ["gamma"]

[[apps]]
name = "epsilon"
namespace = "alpha"
project = "alpha"
source = "epsilon"
requires = ["delta"]
"#,
        );
        let manifest = Manifest::from_toml_str(&source, dir.path()).unwrap();
        assert_eq!(
            manifest.depth(&AppName::new("epsilon").unwrap()).unwrap(),
            4
        );
        assert_eq!(manifest.depth(&AppName::new("alpha").unwrap()).unwrap(), 0);
    }

    #[test]
    fn depth_rejects_cycles() {
        let dir = tempfile::tempdir().unwrap();
        let source = base_manifest(
            r#"
[[apps]]
name = "beta"
namespace = "alpha"
source = "beta"
"#,
        );
        let mut manifest = Manifest::from_toml_str(&source, dir.path()).unwrap();
        // Introduce a cycle after validation; the loader rejects cycles.
        let alpha = AppName::new("alpha").unwrap();
        let beta = AppName::new("beta").unwrap();
        for app in &mut manifest.apps {
            match app.name.as_str() {
                "alpha" => app.requires = vec![beta.clone()],
                "beta" => app.requires = vec![alpha.clone()],
                _ => {}
            }
        }
        let error = manifest.depth(&alpha).unwrap_err();
        assert!(
            matches!(error, ManifestError::Cycle { ref path } if path == "alpha -> beta -> alpha"),
            "{error:?}"
        );
    }

    #[test]
    fn dependency_order_rejects_unknown_apps() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::from_toml_str(&base_manifest(""), dir.path()).unwrap();
        let error = manifest
            .dependency_order(&[AppName::new("missing").unwrap()])
            .unwrap_err();
        assert!(
            matches!(
                error,
                ManifestError::Unknown {
                    kind: "app",
                    ref name,
                    ..
                } if name == "missing"
            ),
            "{error:?}"
        );
    }

    #[test]
    fn depth_rejects_unknown_apps() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::from_toml_str(&base_manifest(""), dir.path()).unwrap();
        let error = manifest
            .depth(&AppName::new("missing").unwrap())
            .unwrap_err();
        assert!(
            matches!(
                error,
                ManifestError::Unknown {
                    kind: "app",
                    ref name,
                    ..
                } if name == "missing"
            ),
            "{error:?}"
        );
    }

    #[test]
    fn both_entry_points_reject_unknown_requirements() {
        let dir = tempfile::tempdir().unwrap();
        let source = base_manifest(
            r#"
[[apps]]
name = "beta"
namespace = "alpha"
source = "beta"
"#,
        );
        let mut manifest = Manifest::from_toml_str(&source, dir.path()).unwrap();
        // Add an unknown requirement after validation; the loader rejects it.
        let beta = AppName::new("beta").unwrap();
        for app in &mut manifest.apps {
            if app.name == beta {
                app.requires = vec![AppName::new("missing").unwrap()];
            }
        }

        let order_error = manifest
            .dependency_order(std::slice::from_ref(&beta))
            .unwrap_err();
        assert!(
            matches!(
                order_error,
                ManifestError::Unknown {
                    kind: "app",
                    ref name,
                    ..
                } if name == "missing"
            ),
            "{order_error:?}"
        );

        let depth_error = manifest.depth(&beta).unwrap_err();
        assert!(
            matches!(
                depth_error,
                ManifestError::Unknown {
                    kind: "app",
                    ref name,
                    ..
                } if name == "missing"
            ),
            "{depth_error:?}"
        );
    }
}
