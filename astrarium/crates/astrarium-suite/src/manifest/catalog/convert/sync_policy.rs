//! Conversion of production and e2e sync policy settings.

use super::super::model::CatalogApplication;
use crate::manifest::SyncPolicySpec;

#[must_use]
pub(super) fn sync_policy(
    application: &CatalogApplication,
    retry_limit: Option<u32>,
) -> SyncPolicySpec {
    let mut policy =
        application
            .sync_policy
            .as_ref()
            .map_or_else(SyncPolicySpec::default, |policy| SyncPolicySpec {
                automated: policy.automated.is_some(),
                prune: policy
                    .automated
                    .as_ref()
                    .is_some_and(|automated| automated.prune),
                self_heal: policy
                    .automated
                    .as_ref()
                    .is_some_and(|automated| automated.self_heal),
                sync_options: policy.sync_options.clone(),
                ..SyncPolicySpec::default()
            });
    if let Some(limit) = retry_limit {
        policy.retry_limit = limit;
    }
    policy
}
