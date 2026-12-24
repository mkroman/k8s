//! Conversion of e2e upgrade test declarations into native upgrade specs.

use super::super::CatalogError;
use super::super::config::CatalogUpgradeDefaults;
use super::super::model::CatalogUpgrade;
use crate::manifest;
use crate::manifest::{UpgradeSecurityProfile, UpgradeSpec};

pub(super) fn upgrade_spec(
    app: &str,
    upgrade: &CatalogUpgrade,
    defaults: &CatalogUpgradeDefaults,
) -> Result<UpgradeSpec, CatalogError> {
    let security_profile = upgrade
        .security_profile
        .as_deref()
        .or(defaults.security_profile.as_deref())
        .unwrap_or("restricted");
    let security_profile = match security_profile {
        "restricted" => UpgradeSecurityProfile::Restricted,
        "none" => UpgradeSecurityProfile::None,
        other => {
            return Err(CatalogError::InvalidUpgradeProfile {
                app: app.to_owned(),
                value: other.to_owned(),
            });
        }
    };
    Ok(UpgradeSpec {
        enabled: upgrade.enabled,
        from_values: upgrade.from_values.clone(),
        from_revision: None,
        container: upgrade.container.clone(),
        data_path: upgrade.data_path.clone(),
        timeout_seconds: upgrade
            .timeout_seconds
            .or(defaults.timeout_seconds)
            .unwrap_or_else(manifest::default_upgrade_timeout),
        security_profile,
        verify_pvc_retention: upgrade
            .verify_pvc_retention
            .or(defaults.verify_pvc_retention)
            .unwrap_or(true),
    })
}
