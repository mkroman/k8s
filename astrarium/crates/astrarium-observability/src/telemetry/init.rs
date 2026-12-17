//! Subscriber, exporter and tracer provider setup.
//!
//! [`init`] installs the tracing subscriber, adds the OTLP batch exporter when
//! the manifest enables it and optionally attaches the trace-file exporter.
//! [`TelemetryGuard`] owns the tracer provider so spans flush before the
//! process exits.

use std::io;

use opentelemetry::KeyValue;
use opentelemetry_otlp::SpanExporter;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing::Subscriber;
use tracing_subscriber::{EnvFilter, fmt};

use super::options::{TelemetryError, TelemetryOptions};
use super::trace_file::TraceFileExporter;
use astrarium_suite::manifest::TelemetryConfig;

/// Keeps the tracer provider alive for the duration of the run.
#[derive(Debug)]
pub struct TelemetryGuard {
    provider: Option<SdkTracerProvider>,
}

impl TelemetryGuard {
    /// Flushes and shuts down the tracer provider.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Shutdown`] when flushing fails.
    pub fn shutdown(&self) -> Result<(), TelemetryError> {
        if let Some(provider) = &self.provider {
            provider
                .shutdown()
                .map_err(|error| TelemetryError::Shutdown(error.to_string()))?;
        }
        Ok(())
    }
}

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        if let Some(provider) = &self.provider {
            // Best effort: the run result must not be replaced by a flush
            // error. The explicit shutdown method reports errors. Shutdown
            // (rather than a plain flush) lets the trace-file exporter publish
            // its buffered spans even when the process returns early.
            let _ = provider.shutdown();
        }
    }
}

/// Installs the tracing subscriber and, when enabled, the OTLP exporter.
///
/// # Errors
///
/// Returns [`TelemetryError`] when the exporter cannot be built or the global
/// subscriber is already set.
pub fn init(
    config: &TelemetryConfig,
    options: &TelemetryOptions,
) -> Result<TelemetryGuard, TelemetryError> {
    use opentelemetry::trace::TracerProvider as _;
    use opentelemetry_otlp::WithExportConfig;
    use tracing_subscriber::layer::SubscriberExt;

    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("astrarium=info,info"));
    let ansi = std::env::var_os("NO_COLOR").is_none() && std::env::var_os("CI").is_none();

    let resource = build_resource(config, options);
    let file_exporter = options
        .trace_file
        .as_ref()
        .map(|path| TraceFileExporter::new(path.clone(), resource.clone()));
    let needs_provider = config.enabled || file_exporter.is_some();

    let (provider, tracer) = if needs_provider {
        let mut builder = SdkTracerProvider::builder().with_resource(resource);
        if config.enabled {
            let exporter = SpanExporter::builder()
                .with_tonic()
                .with_endpoint(&config.otlp_endpoint)
                .build()?;
            builder = builder.with_batch_exporter(exporter);
        }
        if let Some(file_exporter) = file_exporter {
            builder = builder.with_batch_exporter(file_exporter);
        }
        let provider = builder.build();
        let tracer = provider.tracer(config.service_name.clone());
        (Some(provider), Some(tracer))
    } else {
        (None, None)
    };

    let otel_layer = tracer.map(|tracer| tracing_opentelemetry::layer().with_tracer(tracer));

    if options.json {
        let subscriber = tracing_subscriber::registry()
            .with(otel_layer)
            .with(env_filter)
            .with(
                fmt::layer()
                    .json()
                    .with_current_span(true)
                    .with_span_list(true)
                    .with_ansi(false)
                    .with_writer(io::stderr),
            );
        install(subscriber)?;
    } else {
        let subscriber = tracing_subscriber::registry()
            .with(otel_layer)
            .with(env_filter)
            .with(fmt::layer().with_ansi(ansi).with_writer(io::stderr));
        install(subscriber)?;
    }

    Ok(TelemetryGuard { provider })
}

fn build_resource(config: &TelemetryConfig, options: &TelemetryOptions) -> Resource {
    let environment = config.environment.as_deref().unwrap_or("test");
    let mut resource = Resource::builder()
        .with_service_name(config.service_name.clone())
        .with_attribute(KeyValue::new("service.version", env!("CARGO_PKG_VERSION")))
        .with_attribute(KeyValue::new("service.instance.id", options.run_id.clone()))
        .with_attribute(KeyValue::new(
            "deployment.environment.name",
            environment.to_owned(),
        ));
    if let Some(repository) = &options.repository {
        resource =
            resource.with_attribute(KeyValue::new("vcs.repository.url.full", repository.clone()));
    }
    if let Some(revision) = &options.revision {
        resource =
            resource.with_attribute(KeyValue::new("vcs.ref.head.revision", revision.clone()));
    }
    resource.build()
}

fn install<S>(subscriber: S) -> Result<(), TelemetryError>
where
    S: Subscriber + Send + Sync + 'static,
{
    use tracing_subscriber::util::SubscriberInitExt;

    subscriber
        .try_init()
        .map_err(|error| TelemetryError::Subscriber(error.to_string()))
}

#[cfg(test)]
mod tests {
    use opentelemetry::{Key, Value};

    use super::*;

    fn resource_string(resource: &Resource, key: &'static str) -> Option<String> {
        resource
            .get(&Key::new(key))
            .map(|value: Value| value.to_string())
    }

    #[test]
    fn resource_has_the_required_attributes() {
        let config = TelemetryConfig {
            enabled: true,
            otlp_endpoint: "http://localhost:4317".to_owned(),
            service_name: "astrarium".to_owned(),
            environment: Some("ci".to_owned()),
        };
        let options = TelemetryOptions {
            json: false,
            run_id: "run-42".to_owned(),
            repository: Some("https://github.com/mkroman/k8s".to_owned()),
            revision: Some("300f59d".to_owned()),
            trace_file: None,
        };
        let resource = build_resource(&config, &options);
        assert_eq!(
            resource_string(&resource, "service.name").as_deref(),
            Some("astrarium")
        );
        assert_eq!(
            resource_string(&resource, "service.version").as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(
            resource_string(&resource, "service.instance.id").as_deref(),
            Some("run-42")
        );
        assert_eq!(
            resource_string(&resource, "deployment.environment.name").as_deref(),
            Some("ci")
        );
        assert_eq!(
            resource_string(&resource, "vcs.repository.url.full").as_deref(),
            Some("https://github.com/mkroman/k8s")
        );
        assert_eq!(
            resource_string(&resource, "vcs.ref.head.revision").as_deref(),
            Some("300f59d")
        );
    }

    #[test]
    fn resource_defaults_the_environment_to_test() {
        let config = TelemetryConfig {
            enabled: true,
            environment: None,
            ..TelemetryConfig::default()
        };
        let options = TelemetryOptions {
            json: false,
            run_id: "run-1".to_owned(),
            repository: None,
            revision: None,
            trace_file: None,
        };
        let resource = build_resource(&config, &options);
        assert_eq!(
            resource_string(&resource, "deployment.environment.name").as_deref(),
            Some("test")
        );
        assert!(resource_string(&resource, "vcs.repository.url.full").is_none());
    }
}
