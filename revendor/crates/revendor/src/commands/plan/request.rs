//! Planning request and policy types.

use crate::cli::PlanArgs;

/// Policy switches that bound which releases may be selected.
#[derive(Clone, Copy, Default)]
pub(in crate::commands) struct PlanPolicy {
    /// Allow breaking version bumps.
    pub(in crate::commands) allow_major: bool,
    /// Allow a release that removes CRDs.
    pub(in crate::commands) allow_crd_removal: bool,
}

/// Inputs for one plan.
pub(in crate::commands) struct PlanRequest<'cli> {
    /// Component name.
    pub(in crate::commands) component: &'cli str,
    /// Target version, when it was given explicitly.
    pub(in crate::commands) to: Option<&'cli str>,
    /// Select the newest allowed release.
    pub(in crate::commands) latest: bool,
    /// Release-selection policy.
    pub(in crate::commands) policy: PlanPolicy,
    /// Ignore an open human pull request for this component.
    pub(in crate::commands) ignore_in_flight: bool,
    /// Force a fresh change set even if the bot pull request is mergeable.
    pub(in crate::commands) refresh: bool,
}

impl<'cli> PlanRequest<'cli> {
    /// Builds a request from parsed command-line arguments.
    #[must_use]
    pub(in crate::commands) fn from_args(args: &'cli PlanArgs) -> Self {
        Self {
            component: &args.component,
            to: args.to.as_deref(),
            latest: args.latest,
            policy: PlanPolicy {
                allow_major: args.allow_major,
                allow_crd_removal: args.allow_crd_removal,
            },
            ignore_in_flight: args.ignore_in_flight,
            refresh: args.refresh,
        }
    }
}

impl<'cli> From<&'cli PlanArgs> for PlanRequest<'cli> {
    fn from(args: &'cli PlanArgs) -> Self {
        Self::from_args(args)
    }
}
