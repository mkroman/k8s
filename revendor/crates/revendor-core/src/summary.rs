//! Structural summary of a vendored manifest change.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// A compact, review-oriented description of what changed between two manifests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    /// Number of `---` document separators before.
    pub documents_before: usize,
    /// Number of `---` document separators after.
    pub documents_after: usize,
    /// Lines that appear more often in the new file.
    pub lines_added: usize,
    /// Lines that appear more often in the old file.
    pub lines_removed: usize,
    /// CRDs present only in the new file.
    pub crds_added: Vec<String>,
    /// CRDs present only in the old file.
    pub crds_removed: Vec<String>,
    /// Top-level kinds present only in the new file.
    pub kinds_added: Vec<String>,
    /// Top-level kinds present only in the old file.
    pub kinds_removed: Vec<String>,
    /// Image references present only in the new file.
    pub images_added: Vec<String>,
    /// Image references present only in the old file.
    pub images_removed: Vec<String>,
}

/// Computes the structural summary between two manifest blobs.
#[must_use]
pub fn summarize(before: &[u8], after: &[u8]) -> Summary {
    let before = String::from_utf8_lossy(before);
    let after = String::from_utf8_lossy(after);

    let (lines_added, lines_removed) = line_delta(&before, &after);

    Summary {
        documents_before: documents(&before),
        documents_after: documents(&after),
        lines_added,
        lines_removed,
        crds_added: difference(&crds(&after), &crds(&before)),
        crds_removed: difference(&crds(&before), &crds(&after)),
        kinds_added: difference(&kinds(&after), &kinds(&before)),
        kinds_removed: difference(&kinds(&before), &kinds(&after)),
        images_added: difference(&images(&after), &images(&before)),
        images_removed: difference(&images(&before), &images(&after)),
    }
}

fn difference(left: &BTreeSet<String>, right: &BTreeSet<String>) -> Vec<String> {
    left.difference(right).cloned().collect()
}

fn documents(text: &str) -> usize {
    text.lines().filter(|line| line.trim_end() == "---").count()
}

fn kinds(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix("kind: "))
        .map(|kind| kind.trim().to_owned())
        .filter(|kind| !kind.is_empty())
        .collect()
}

fn crds(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut pending = false;
    for line in text.lines() {
        if line.trim_end() == "---" {
            pending = false;
            continue;
        }
        if let Some(kind) = line.strip_prefix("kind: ") {
            pending = kind.trim() == "CustomResourceDefinition";
            continue;
        }
        if pending && let Some(name) = line.strip_prefix("  name: ") {
            found.insert(name.trim().to_owned());
            pending = false;
        }
    }
    found
}

fn image_regex() -> Option<&'static Regex> {
    static REGEX: OnceLock<Option<Regex>> = OnceLock::new();
    REGEX
        .get_or_init(|| Regex::new(r"(?m)^\s*(?:-\s*)?image:\s*(\S+)\s*$").ok())
        .as_ref()
}

fn images(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let Some(regex) = image_regex() else {
        return found;
    };
    for capture in regex.captures_iter(text) {
        if let Some(image) = capture.get(1) {
            found.insert(image.as_str().to_owned());
        }
    }
    found
}

fn line_delta(before: &str, after: &str) -> (usize, usize) {
    let mut counts: BTreeMap<&str, i64> = BTreeMap::new();
    for line in before.lines() {
        *counts.entry(line).or_default() -= 1;
    }
    for line in after.lines() {
        *counts.entry(line).or_default() += 1;
    }
    let added = counts.values().filter(|value| **value > 0).sum::<i64>();
    let removed = counts
        .values()
        .filter(|value| **value < 0)
        .map(|value| -value)
        .sum::<i64>();
    (
        usize::try_from(added.unsigned_abs()).unwrap_or(usize::MAX),
        usize::try_from(removed.unsigned_abs()).unwrap_or(usize::MAX),
    )
}

#[cfg(test)]
mod tests {
    const BEFORE: &str = "kind: CustomResourceDefinition\nmetadata:\n  name: a.example.com\n---\nkind: Deployment\nspec:\n  template:\n    spec:\n      containers:\n      - image: example/app:1.0.0\n";
    const AFTER: &str = "kind: CustomResourceDefinition\nmetadata:\n  name: a.example.com\n---\nkind: CustomResourceDefinition\nmetadata:\n  name: b.example.com\n---\nkind: Deployment\nspec:\n  template:\n    spec:\n      containers:\n      - image: example/app:1.1.0\n";

    #[test]
    fn reports_added_and_removed_items() {
        let summary = super::summarize(BEFORE.as_bytes(), AFTER.as_bytes());
        assert_eq!(summary.crds_added, vec!["b.example.com"]);
        assert_eq!(summary.crds_removed, Vec::<String>::new());
        assert_eq!(summary.images_added, vec!["example/app:1.1.0"]);
        assert_eq!(summary.images_removed, vec!["example/app:1.0.0"]);
        assert!(
            summary.lines_added > 0,
            "the new manifest adds lines: {summary:?}"
        );
        assert!(
            summary.lines_removed > 0,
            "the new manifest removes lines: {summary:?}"
        );
    }
}
