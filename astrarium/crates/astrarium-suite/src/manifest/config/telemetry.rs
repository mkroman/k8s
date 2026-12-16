//! OpenTelemetry export settings.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::default_true;

/// OpenTelemetry export settings.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TelemetryConfig {
    /// Export traces to OTLP.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// The OTLP/gRPC endpoint.
    #[serde(default = "default_otlp_endpoint")]
    pub otlp_endpoint: String,
    /// The `service.name` resource attribute.
    #[serde(default = "default_service_name")]
    pub service_name: String,
    /// The `deployment.environment.name` resource attribute.
    pub environment: Option<String>,
}

fn default_otlp_endpoint() -> String {
    "http://localhost:4317".to_owned()
}

fn default_service_name() -> String {
    "astrarium".to_owned()
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            otlp_endpoint: default_otlp_endpoint(),
            service_name: default_service_name(),
            environment: None,
        }
    }
}
