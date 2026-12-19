//! Batched issue and pull request existence lookups.

use std::collections::{BTreeMap, BTreeSet};

use reqwest::Method;
use revendor_core::RepositoryId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::Client;
use crate::error::{GithubError, Result};
use crate::http::{self, API};

/// Maximum number of issue numbers sent in one GraphQL query.
const MAX_ISSUES_PER_LOOKUP: usize = 100;

/// The kind of an issue reference returned by GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum IssueKind {
    /// A repository issue.
    Issue,
    /// A pull request.
    PullRequest,
}

/// Details of one existing issue or pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct IssueDetails {
    /// The issue or pull request number.
    pub(crate) number: u64,
    /// Whether the number refers to an issue or a pull request.
    pub(crate) kind: IssueKind,
}

/// A GraphQL issue-or-pull-request lookup response.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawIssueLookup {
    data: Option<RawIssueLookupData>,
    errors: Vec<RawGraphQlError>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawIssueLookupData {
    repository: Option<BTreeMap<String, Option<RawIssueNode>>>,
}

#[derive(Debug, Deserialize)]
struct RawIssueNode {
    #[serde(rename = "__typename")]
    typename: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawGraphQlError {
    message: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    path: Vec<Value>,
}

impl Client {
    /// Fetches details for the issue or pull request numbers in `source` that
    /// exist.
    ///
    /// Numbers are deduplicated, sorted, and sent in GraphQL batches of at most
    /// [`MAX_ISSUES_PER_LOOKUP`] aliases.
    pub(crate) async fn fetch_issue_details(
        &self,
        source: &RepositoryId,
        numbers: &[u64],
    ) -> Result<BTreeMap<u64, IssueDetails>> {
        let (owner, name) = http::repo_parts(source.locator())?;
        let url = http::endpoint(API, &["graphql"])?;
        let mut details = BTreeMap::new();
        for batch in numbers.chunks(MAX_ISSUES_PER_LOOKUP) {
            let body = serde_json::json!({
                "query": issue_query(batch),
                "variables": {
                    "owner": owner,
                    "name": name,
                },
            });
            let raw: RawIssueLookup = self.request_json(Method::POST, &url, Some(&body)).await?;
            details.extend(decode_issue_lookup(raw, batch)?);
        }
        Ok(details)
    }
}

/// Canonicalizes issue numbers into the sorted, unique subset GitHub can address.
#[must_use]
pub(crate) fn canonical_issue_numbers(numbers: &BTreeSet<u64>) -> Vec<u64> {
    numbers
        .iter()
        .copied()
        .filter(|&number| number > 0 && i32::try_from(number).is_ok())
        .collect()
}

#[must_use]
fn issue_query(numbers: &[u64]) -> String {
    use std::fmt::Write as _;

    let mut query = String::with_capacity(90 + numbers.len() * 50);
    query.push_str(
        "query($owner: String!, $name: String!) { repository(owner: $owner, name: $name) {",
    );
    let indexed_numbers = numbers.iter().enumerate();
    for (index, number) in indexed_numbers {
        let _ = write!(
            query,
            " i{index}: issueOrPullRequest(number: {number}) {{ __typename }}"
        );
    }
    query.push_str(" } }");
    query
}

fn decode_issue_lookup(
    response: RawIssueLookup,
    numbers: &[u64],
) -> Result<BTreeMap<u64, IssueDetails>> {
    let errors: Vec<_> = response
        .errors
        .into_iter()
        .filter(|error| !is_missing_alias_error(error, numbers.len()))
        .map(|error| error.message)
        .collect();
    if !errors.is_empty() {
        return Err(GithubError::GraphQl {
            message: errors.join("; "),
        });
    }
    let data = response.data.ok_or_else(|| GithubError::MissingField {
        context: "issue lookup".to_owned(),
        field: "data".to_owned(),
    })?;
    let repository = data.repository.ok_or_else(|| GithubError::MissingField {
        context: "issue lookup".to_owned(),
        field: "data.repository".to_owned(),
    })?;
    let mut details = BTreeMap::new();
    for (alias, node) in repository {
        let Some(index) = alias
            .strip_prefix('i')
            .and_then(|index| index.parse::<usize>().ok())
        else {
            continue;
        };
        let Some(node) = node else {
            continue;
        };
        let kind = match node.typename.as_str() {
            "Issue" => IssueKind::Issue,
            "PullRequest" => IssueKind::PullRequest,
            _ => continue,
        };
        if let Some(number) = numbers.get(index) {
            details.insert(
                *number,
                IssueDetails {
                    number: *number,
                    kind,
                },
            );
        }
    }
    Ok(details)
}

#[must_use]
fn is_missing_alias_error(error: &RawGraphQlError, requested: usize) -> bool {
    if error.kind.as_deref() != Some("NOT_FOUND") {
        return false;
    }
    let [repository, alias] = error.path.as_slice() else {
        return false;
    };
    if repository.as_str() != Some("repository") {
        return false;
    }
    alias
        .as_str()
        .and_then(|alias| alias.strip_prefix('i'))
        .and_then(|index| index.parse::<usize>().ok())
        .is_some_and(|index| index < requested)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use serde_json::Error as JsonError;

    use super::{IssueDetails, IssueKind, RawIssueLookup};
    use crate::error::GithubError;

    #[test]
    fn canonicalizes_issue_numbers() {
        let numbers = BTreeSet::from([42, 7, 0, 2_147_483_648]);
        assert_eq!(super::canonical_issue_numbers(&numbers), vec![7, 42]);
    }

    #[test]
    fn builds_one_query_with_aliases() {
        let query = super::issue_query(&[7, 42]);
        assert!(
            query.contains("query($owner: String!, $name: String!)"),
            "{query}"
        );
        assert!(
            query.contains("i0: issueOrPullRequest(number: 7) { __typename }"),
            "{query}"
        );
        assert!(
            query.contains("i1: issueOrPullRequest(number: 42) { __typename }"),
            "{query}"
        );
    }

    #[test]
    fn decodes_existing_issues_and_pull_requests() -> Result<(), JsonError> {
        let value = serde_json::json!({
            "data": {
                "repository": {
                    "i0": {"__typename": "Issue"},
                    "i1": null,
                    "i2": {"__typename": "PullRequest"}
                }
            }
        });
        let response: RawIssueLookup = serde_json::from_value(value)?;
        let details =
            super::decode_issue_lookup(response, &[7, 42, 99]).expect("issue lookup decodes");
        assert_eq!(
            details,
            BTreeMap::from([
                (
                    7,
                    IssueDetails {
                        number: 7,
                        kind: IssueKind::Issue,
                    },
                ),
                (
                    99,
                    IssueDetails {
                        number: 99,
                        kind: IssueKind::PullRequest,
                    },
                ),
            ])
        );
        Ok(())
    }

    #[test]
    fn ignores_not_found_errors_for_requested_aliases() -> Result<(), JsonError> {
        let value = serde_json::json!({
            "data": {
                "repository": {
                    "i0": {"__typename": "Issue"},
                    "i1": null,
                    "i2": {"__typename": "PullRequest"}
                }
            },
            "errors": [{
                "type": "NOT_FOUND",
                "path": ["repository", "i1"],
                "message": "Could not resolve to an Issue or PullRequest with the number of 42."
            }]
        });
        let response: RawIssueLookup = serde_json::from_value(value)?;
        let details =
            super::decode_issue_lookup(response, &[7, 42, 99]).expect("issue lookup decodes");
        assert_eq!(details.keys().copied().collect::<Vec<_>>(), vec![7, 99]);
        assert_eq!(details[&7].kind, IssueKind::Issue);
        assert_eq!(details[&99].kind, IssueKind::PullRequest);
        Ok(())
    }

    #[test]
    fn surfaces_graphql_errors() -> Result<(), JsonError> {
        let value = serde_json::json!({
            "errors": [{"message": "rate limited"}]
        });
        let response: RawIssueLookup = serde_json::from_value(value)?;
        assert!(
            matches!(
                super::decode_issue_lookup(response, &[7]),
                Err(GithubError::GraphQl { message }) if message == "rate limited"
            ),
            "plain GraphQL errors should surface with their message"
        );
        Ok(())
    }

    #[test]
    fn rejects_not_found_errors_that_do_not_name_a_requested_alias() -> Result<(), JsonError> {
        let value = serde_json::json!({
            "data": {"repository": null},
            "errors": [{
                "type": "NOT_FOUND",
                "path": ["repository"],
                "message": "Could not resolve to a Repository with the name 'example/missing'."
            }]
        });
        let response: RawIssueLookup = serde_json::from_value(value)?;
        assert!(
            matches!(
                super::decode_issue_lookup(response, &[7]),
                Err(GithubError::GraphQl { message })
                    if message.contains("Could not resolve to a Repository")
            ),
            "a repository-level NOT_FOUND must surface as a GraphQL error"
        );
        Ok(())
    }

    #[test]
    fn surfaces_non_not_found_errors_even_with_partial_data() -> Result<(), JsonError> {
        let value = serde_json::json!({
            "data": {"repository": {"i0": {"__typename": "Issue"}}},
            "errors": [{
                "type": "FORBIDDEN",
                "path": ["repository", "i0"],
                "message": "Resource not accessible"
            }]
        });
        let response: RawIssueLookup = serde_json::from_value(value)?;
        assert!(
            matches!(
                super::decode_issue_lookup(response, &[7]),
                Err(GithubError::GraphQl { message }) if message == "Resource not accessible"
            ),
            "a non-NOT_FOUND error must surface even when partial data is present"
        );
        Ok(())
    }
}
