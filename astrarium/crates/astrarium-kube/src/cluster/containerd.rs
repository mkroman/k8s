//! Containerd configuration contract shared by kind and node verification.
//!
//! Spegel and the registry mirrors depend on these settings. The kind
//! configuration patch writes them, and node verification checks that kind
//! actually applied them.

struct RequiredSetting {
    line: &'static str,
    message: &'static str,
}

const REQUIRED_SETTINGS: &[RequiredSetting] = &[
    RequiredSetting {
        line: "config_path = \"/etc/containerd/certs.d\"",
        message: "config_path is not /etc/containerd/certs.d",
    },
    RequiredSetting {
        line: "discard_unpacked_layers = false",
        message: "discard_unpacked_layers is not false",
    },
    RequiredSetting {
        line: "content_sharing_policy = \"isolated\"",
        message: "content_sharing_policy is not isolated",
    },
];

/// The containerd settings Spegel and the registry mirrors rely on.
pub(super) const PATCH: &str = "\
[plugins.\"io.containerd.grpc.v1.cri\".registry]
  config_path = \"/etc/containerd/certs.d\"
[plugins.\"io.containerd.grpc.v1.cri\".containerd]
  discard_unpacked_layers = false
[plugins.\"io.containerd.metadata.v1.bolt\"]
  content_sharing_policy = \"isolated\"";

/// Returns the failure message for the first required setting missing from a
/// config string, matching trimmed lines.
pub(super) fn missing_setting(config: &str) -> Option<&'static str> {
    REQUIRED_SETTINGS
        .iter()
        .find(|setting| !config.lines().any(|line| line.trim() == setting.line))
        .map(|setting| setting.message)
}

/// Returns whether every required containerd setting is present.
#[must_use]
pub(super) fn has_all_settings(config: &str) -> bool {
    missing_setting(config).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_contains_every_required_setting() {
        for setting in REQUIRED_SETTINGS {
            assert!(
                PATCH.lines().any(|line| line.trim() == setting.line),
                "patch is missing {}",
                setting.line
            );
        }
        assert!(has_all_settings(PATCH));
        assert_eq!(missing_setting(PATCH), None);
    }

    #[test]
    fn reports_the_exact_message_for_each_missing_setting() {
        for setting in REQUIRED_SETTINGS {
            let config = PATCH
                .lines()
                .filter(|line| line.trim() != setting.line)
                .collect::<Vec<_>>()
                .join("\n");
            assert!(!has_all_settings(&config));
            assert_eq!(missing_setting(&config), Some(setting.message));
        }
    }

    #[test]
    fn matches_trimmed_lines_only() {
        let padded = format!(
            "  {}\n\t{}\n {}  ",
            REQUIRED_SETTINGS[0].line, REQUIRED_SETTINGS[1].line, REQUIRED_SETTINGS[2].line
        );
        assert!(has_all_settings(&padded));

        let commented = format!("{} # override", REQUIRED_SETTINGS[0].line);
        assert_eq!(
            missing_setting(&commented),
            Some(REQUIRED_SETTINGS[0].message)
        );
    }
}
