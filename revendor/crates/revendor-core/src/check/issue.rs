//! Problems reported by the offline check.

/// One problem found by `revendor check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckIssue {
    /// Component the issue belongs to, when known.
    pub component: Option<String>,
    /// Human-readable explanation.
    pub message: String,
}

impl CheckIssue {
    pub(super) fn new(component: Option<&str>, message: impl Into<String>) -> Self {
        let message: String = message.into();
        Self {
            component: component.map(ToOwned::to_owned),
            message,
        }
    }
}
