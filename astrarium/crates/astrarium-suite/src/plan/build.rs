//! Plan construction from explicit or whole-suite selections.

use std::collections::{BTreeMap, VecDeque};

use crate::manifest::Manifest;
use crate::{AppName, Revision};

use super::{Plan, PlanError, PlannedApp, SelectionReason};

/// Builds a plan containing every app.
///
/// # Errors
///
/// Returns [`PlanError::Manifest`] for an invalid dependency graph.
pub fn select_all(manifest: &Manifest, head: Revision) -> Result<Plan, PlanError> {
    let selected = manifest
        .apps
        .iter()
        .map(|app| (app.name.clone(), SelectionReason::All))
        .collect();
    build_plan(manifest, selected, None, head)
}

/// Builds a plan for explicitly selected apps and their prerequisites.
///
/// # Errors
///
/// Returns [`PlanError::UnknownApp`] for an undeclared app and
/// [`PlanError::Manifest`] for an invalid dependency graph.
pub fn select_explicit(
    manifest: &Manifest,
    selected: &[AppName],
    head: Revision,
) -> Result<Plan, PlanError> {
    for app in selected {
        if manifest.app(app.as_str()).is_none() {
            return Err(PlanError::UnknownApp(app.to_string()));
        }
    }
    let selected = selected
        .iter()
        .map(|name| (name.clone(), SelectionReason::Explicit))
        .collect();
    build_plan(manifest, selected, None, head)
}

/// Adds transitive prerequisites and orders the selected apps.
///
/// # Errors
///
/// Returns [`PlanError::UnknownApp`] when a selected app or prerequisite is not
/// declared, and [`PlanError::Manifest`] when the dependency graph is invalid.
pub fn build_plan(
    manifest: &Manifest,
    selected: Vec<(AppName, SelectionReason)>,
    base: Option<Revision>,
    head: Revision,
) -> Result<Plan, PlanError> {
    let mut reasons: BTreeMap<AppName, SelectionReason> = selected.into_iter().collect();
    let mut queue: VecDeque<AppName> = manifest
        .apps
        .iter()
        .filter(|app| reasons.contains_key(&app.name))
        .map(|app| app.name.clone())
        .collect();

    while let Some(name) = queue.pop_front() {
        let spec = manifest
            .app(name.as_str())
            .ok_or_else(|| PlanError::UnknownApp(name.to_string()))?;
        for requirement in &spec.requires {
            if !reasons.contains_key(requirement) {
                reasons.insert(
                    requirement.clone(),
                    SelectionReason::DependencyOf(name.clone()),
                );
                queue.push_back(requirement.clone());
            }
        }
    }

    let selected_names: Vec<AppName> = manifest
        .apps
        .iter()
        .filter(|app| reasons.contains_key(&app.name))
        .map(|app| app.name.clone())
        .collect();
    let ordered = manifest.dependency_order(&selected_names)?;

    let mut apps = Vec::with_capacity(ordered.len());
    for name in ordered {
        let spec = manifest
            .app(name.as_str())
            .ok_or_else(|| PlanError::UnknownApp(name.to_string()))?;
        let reason = reasons
            .remove(&name)
            .ok_or_else(|| PlanError::UnknownApp(name.to_string()))?;
        let depth = manifest.depth(&name)?;
        apps.push(PlannedApp {
            name,
            reason,
            wave: sync_wave(depth),
            requires: spec.requires.clone(),
        });
    }

    Ok(Plan { base, head, apps })
}

fn sync_wave(depth: u32) -> i32 {
    -10 * i32::try_from(depth).unwrap_or(i32::MAX / 10)
}
