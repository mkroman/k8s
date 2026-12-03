//! Checks for inline version pins in hand-written files.

use std::path::Path;

use regex::Regex;

use super::CheckIssue;
use crate::catalog::Edit;
use crate::lock::Lock;
use crate::path::read_text;
use crate::template::render;

/// Checks one catalog edit against the worktree and the locked version.
pub(super) fn check_edit(
    root: &Path,
    name: &str,
    lock: &Lock,
    edit: &Edit,
    issues: &mut Vec<CheckIssue>,
) {
    let content = match read_text(root, &edit.path) {
        Ok(content) => content,
        Err(error) => {
            issues.push(CheckIssue::new(Some(name), error.to_string()));
            return;
        }
    };
    let Some(regex) = versioned_regex(&edit.find) else {
        issues.push(CheckIssue::new(
            Some(name),
            format!("edit pattern {:?} cannot be compiled", edit.find),
        ));
        return;
    };
    let mut found = 0;
    for capture in regex.captures_iter(&content) {
        found += 1;
        if let Some(version) = capture.name("version")
            && version.as_str() != lock.version
        {
            {
                issues.push(CheckIssue::new(
                    Some(name),
                    format!(
                        "{} has {} at version {}, lock records {}",
                        edit.path,
                        edit.find,
                        version.as_str(),
                        lock.version
                    ),
                ));
            }
        }
    }
    if found != edit.count {
        issues.push(CheckIssue::new(
            Some(name),
            format!(
                "{} contains {} matches for {:?}, expected {}",
                edit.path, found, edit.find, edit.count
            ),
        ));
    }
    let expected = render(&edit.replace, &lock.version, &lock.version);
    if content.matches(&expected).count() < edit.count {
        issues.push(CheckIssue::new(
            Some(name),
            format!("{} is missing {:?}", edit.path, expected),
        ));
    }
}

fn versioned_regex(template: &str) -> Option<Regex> {
    let mut pattern = String::new();
    let mut rest = template;
    while let Some(index) = rest.find("{current_version}") {
        pattern.push_str(&regex::escape(&rest[..index]));
        pattern.push_str(r"(?P<version>[0-9]+\.[0-9]+\.[0-9]+)");
        rest = &rest[index + "{current_version}".len()..];
    }
    pattern.push_str(&regex::escape(rest));
    Regex::new(&pattern).ok()
}
