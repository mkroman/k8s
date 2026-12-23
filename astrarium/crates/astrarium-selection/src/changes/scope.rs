//! Pure scope evaluation over changed paths and discovered units.

use std::collections::BTreeSet;

use super::config::Selector;
use super::glob::PathPattern;
use super::model::{Decision, Reason, RepoPath, Target};

/// Chart and Kustomization roots discovered in one tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Discovery {
    pub(crate) charts: BTreeSet<Target>,
    pub(crate) kustomizations: BTreeSet<Target>,
}

/// The outcome of evaluating a scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScopeSelection {
    pub(crate) decision: Decision,
    pub(crate) targets: Vec<Target>,
    pub(crate) reasons: Vec<Reason>,
}

/// Evaluates one scope from changed paths and base/head unit discoveries.
pub(crate) fn evaluate(
    selector: &Selector,
    full_on: &[PathPattern],
    changed: &BTreeSet<RepoPath>,
    base: &Discovery,
    head: &Discovery,
    config_paths: &[RepoPath],
) -> ScopeSelection {
    let changed_config_paths: Vec<RepoPath> = config_paths
        .iter()
        .filter(|path| changed.contains(*path))
        .cloned()
        .collect();
    if !changed_config_paths.is_empty() {
        return run_full(Reason::ConfigChanged {
            paths: changed_config_paths,
        });
    }

    let full_on_paths: Vec<RepoPath> = changed
        .iter()
        .filter(|path| full_on.iter().any(|pattern| path.matches(pattern)))
        .cloned()
        .collect();
    if !full_on_paths.is_empty() {
        return run_full(Reason::FullOn {
            paths: full_on_paths,
        });
    }

    match selector {
        Selector::Paths { include, exclude } => {
            let matched: Vec<RepoPath> = changed
                .iter()
                .filter(|path| {
                    include.iter().any(|pattern| path.matches(pattern))
                        && !exclude.iter().any(|pattern| path.matches(pattern))
                })
                .cloned()
                .collect();
            if matched.is_empty() {
                skip()
            } else {
                run_full(Reason::Changed { paths: matched })
            }
        }
        Selector::Charts => evaluate_units(changed, base, head, UnitKind::Charts),
        Selector::Kustomizations => evaluate_units(changed, base, head, UnitKind::Kustomizations),
    }
}

#[derive(Clone, Copy)]
enum UnitKind {
    Charts,
    Kustomizations,
}

fn evaluate_units(
    changed: &BTreeSet<RepoPath>,
    base: &Discovery,
    head: &Discovery,
    kind: UnitKind,
) -> ScopeSelection {
    let (base_units, head_units) = match kind {
        UnitKind::Charts => (&base.charts, &head.charts),
        UnitKind::Kustomizations => (&base.kustomizations, &head.kustomizations),
    };

    let removed: Vec<Target> = base_units.difference(head_units).cloned().collect();
    if !removed.is_empty() {
        return run_full(Reason::UnitRemoved { units: removed });
    }

    let mut targets = BTreeSet::new();
    let mut matched_paths = BTreeSet::new();
    for path in changed {
        let selected = match kind {
            UnitKind::Charts => head_units
                .iter()
                .filter(|target| target.contains(path))
                .cloned()
                .collect::<Vec<_>>(),
            UnitKind::Kustomizations => deepest_enclosing(head_units, path)
                .into_iter()
                .collect::<Vec<_>>(),
        };
        if !selected.is_empty() {
            matched_paths.insert(path.clone());
            targets.extend(selected);
        }
    }

    if targets.is_empty() {
        return skip();
    }

    ScopeSelection {
        decision: Decision::Run,
        targets: targets.into_iter().collect(),
        reasons: vec![Reason::Changed {
            paths: matched_paths.into_iter().collect(),
        }],
    }
}

fn deepest_enclosing(units: &BTreeSet<Target>, path: &RepoPath) -> Option<Target> {
    let max_depth = units
        .iter()
        .filter(|target| target.contains(path))
        .map(Target::depth)
        .max()?;
    units
        .iter()
        .filter(|target| target.contains(path) && target.depth() == max_depth)
        .min()
        .cloned()
}

const fn skip() -> ScopeSelection {
    ScopeSelection {
        decision: Decision::Skip,
        targets: Vec::new(),
        reasons: Vec::new(),
    }
}

fn run_full(reason: Reason) -> ScopeSelection {
    ScopeSelection {
        decision: Decision::RunFull,
        targets: Vec::new(),
        reasons: vec![reason],
    }
}
