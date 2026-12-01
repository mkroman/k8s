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
        let mut order = Vec::new();
        let mut state = HashMap::<String, VisitState>::new();
        let mut stack = Vec::new();

        for name in selected {
            self.visit(name, &mut state, &mut stack, &mut order)?;
        }
        Ok(order)
    }

    fn visit(
        &self,
        name: &AppName,
        state: &mut HashMap<String, VisitState>,
        stack: &mut Vec<String>,
        order: &mut Vec<AppName>,
    ) -> Result<(), ManifestError> {
        match state.get(name.as_str()) {
            Some(VisitState::Done) => return Ok(()),
            Some(VisitState::Visiting) => {
                let cycle_start = stack
                    .iter()
                    .position(|entry| entry == name.as_str())
                    .unwrap_or(0);
                let mut cycle = stack[cycle_start..].to_vec();
                cycle.push(name.to_string());
                return Err(ManifestError::Cycle {
                    path: cycle.join(" -> "),
                });
            }
            None => {}
        }

        let app = self
            .app(name.as_str())
            .ok_or_else(|| ManifestError::Unknown {
                kind: "app",
                name: name.to_string(),
                context: "dependency graph".to_owned(),
            })?;

        state.insert(name.to_string(), VisitState::Visiting);
        stack.push(name.to_string());
        for requirement in &app.requires {
            self.visit(requirement, state, stack, order)?;
        }
        stack.pop();
        state.insert(name.to_string(), VisitState::Done);
        order.push(name.clone());
        Ok(())
    }

    /// Returns the dependency depth of an app, used to derive sync waves.
    ///
    /// # Errors
    ///
    /// Returns [`ManifestError`] when the app or one of its dependencies is
    /// unknown or part of a cycle.
    pub fn depth(&self, name: &AppName) -> Result<u32, ManifestError> {
        let mut memo = HashMap::new();
        self.depth_inner(name, &mut memo, &mut Vec::new())
    }

    fn depth_inner(
        &self,
        name: &AppName,
        memo: &mut HashMap<String, u32>,
        stack: &mut Vec<String>,
    ) -> Result<u32, ManifestError> {
        if let Some(depth) = memo.get(name.as_str()) {
            return Ok(*depth);
        }
        if stack.iter().any(|entry| entry == name.as_str()) {
            let mut cycle = stack.clone();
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
                context: "dependency depth".to_owned(),
            })?;
        stack.push(name.to_string());
        let mut depth = 0;
        for requirement in &app.requires {
            depth = depth.max(self.depth_inner(requirement, memo, stack)? + 1);
        }
        stack.pop();
        memo.insert(name.to_string(), depth);
        Ok(depth)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VisitState {
    Visiting,
    Done,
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
}
