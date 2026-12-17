//! Buffered OTLP JSON file exporter.

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::{OTelSdkError, OTelSdkResult};
use opentelemetry_sdk::trace::{SpanData, SpanExporter};

use super::encode;

/// Buffers exported spans and writes them to one OTLP JSON file on shutdown.
///
/// The file is written exactly once, by `shutdown_with_timeout`. `force_flush`
/// is a no-op so periodic flushes do not rewrite the whole file.
#[derive(Debug)]
pub(crate) struct TraceFileExporter {
    path: PathBuf,
    resource: Mutex<Resource>,
    spans: Mutex<Vec<SpanData>>,
}

impl TraceFileExporter {
    /// Creates an exporter for `path`, using `resource` for every span.
    pub(crate) const fn new(path: PathBuf, resource: Resource) -> Self {
        Self {
            path,
            resource: Mutex::new(resource),
            spans: Mutex::new(Vec::new()),
        }
    }

    fn write_file(&self) -> OTelSdkResult {
        let spans = self
            .spans
            .lock()
            .map_err(|_| OTelSdkError::InternalFailure("trace file span lock poisoned".to_owned()))?
            .clone();
        let resource = self
            .resource
            .lock()
            .map_err(|_| {
                OTelSdkError::InternalFailure("trace file resource lock poisoned".to_owned())
            })?
            .clone();
        let document = encode::to_json(&resource, &spans);
        let parent = self.path.parent();
        if let Some(parent) = parent
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| {
                OTelSdkError::InternalFailure(format!(
                    "failed to create trace directory {}: {error}",
                    parent.display()
                ))
            })?;
        }
        let temporary = self.path.with_extension("json.tmp");
        let encoded = serde_json::to_vec_pretty(&document).map_err(|error| {
            OTelSdkError::InternalFailure(format!("failed to encode trace JSON: {error}"))
        })?;
        fs::write(&temporary, encoded).map_err(|error| {
            OTelSdkError::InternalFailure(format!(
                "failed to write trace file {}: {error}",
                temporary.display()
            ))
        })?;
        fs::rename(&temporary, &self.path).map_err(|error| {
            OTelSdkError::InternalFailure(format!(
                "failed to publish trace file {}: {error}",
                self.path.display()
            ))
        })?;
        Ok(())
    }
}

impl SpanExporter for TraceFileExporter {
    fn export(&self, batch: Vec<SpanData>) -> impl Future<Output = OTelSdkResult> + Send {
        let result = self.spans.lock().map_or_else(
            |_| {
                Err(OTelSdkError::InternalFailure(
                    "trace file span lock poisoned".to_owned(),
                ))
            },
            |mut spans| {
                spans.extend(batch);
                Ok(())
            },
        );
        std::future::ready(result)
    }

    fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
        self.write_file()
    }

    fn force_flush(&self) -> OTelSdkResult {
        // Spans stay buffered until shutdown, so a periodic flush must not
        // rewrite the whole file.
        Ok(())
    }

    fn set_resource(&mut self, resource: &Resource) {
        let mut current = self
            .resource
            .lock()
            .expect("trace file resource lock poisoned");
        *current = resource.clone();
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::fs;
    use std::time::{Duration, UNIX_EPOCH};

    use opentelemetry::trace::{
        SpanContext, SpanId, SpanKind, Status, TraceFlags, TraceId, TraceState,
    };
    use opentelemetry::{InstrumentationScope, KeyValue};
    use opentelemetry_sdk::Resource;
    use opentelemetry_sdk::trace::{SpanData, SpanEvents, SpanExporter, SpanLinks};
    use serde_json::Value as JsonValue;
    use tokio::runtime::Builder;

    use super::TraceFileExporter;

    fn span() -> SpanData {
        let trace_id = TraceId::from_bytes([1; 16]);
        let span_id = SpanId::from_bytes([2; 8]);
        SpanData {
            span_context: SpanContext::new(
                trace_id,
                span_id,
                TraceFlags::SAMPLED,
                false,
                TraceState::default(),
            ),
            parent_span_id: SpanId::INVALID,
            parent_span_is_remote: false,
            span_kind: SpanKind::Server,
            name: Cow::Borrowed("RUN astrarium"),
            start_time: UNIX_EPOCH + Duration::from_nanos(1_000),
            end_time: UNIX_EPOCH + Duration::from_nanos(2_000),
            attributes: vec![KeyValue::new("cicd.pipeline.name", "suite")],
            dropped_attributes_count: 0,
            events: SpanEvents::default(),
            links: SpanLinks::default(),
            status: Status::Ok,
            instrumentation_scope: InstrumentationScope::builder("astrarium").build(),
        }
    }

    #[test]
    fn writes_one_file() {
        let directory = tempfile::tempdir().expect("create temporary directory");
        let path = directory.path().join("trace.json");
        let exporter = TraceFileExporter::new(
            path.clone(),
            Resource::builder().with_service_name("astrarium").build(),
        );
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build Tokio runtime");
        runtime.block_on(async {
            exporter
                .export(vec![span()])
                .await
                .expect("build Tokio runtime");
            exporter.shutdown().expect("export span");
        });
        let value: JsonValue =
            serde_json::from_str(&fs::read_to_string(path).expect("export span"))
                .expect("shut down exporter");
        assert_eq!(
            value["resourceSpans"]
                .as_array()
                .expect("read trace file")
                .len(),
            1
        );
    }

    #[test]
    fn force_flush_does_not_write_the_file() {
        let directory = tempfile::tempdir().expect("create temporary directory");
        let path = directory.path().join("trace.json");
        let exporter = TraceFileExporter::new(
            path.clone(),
            Resource::builder().with_service_name("astrarium").build(),
        );
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build Tokio runtime");
        runtime.block_on(async {
            exporter
                .export(vec![span()])
                .await
                .expect("build Tokio runtime");
            exporter.force_flush().expect("export span");
            assert!(!path.exists(), "force_flush must not write the trace file");
            exporter.shutdown().expect("shut down exporter");
        });
        let value: JsonValue =
            serde_json::from_str(&fs::read_to_string(&path).expect("shut down exporter"))
                .expect("shut down exporter");
        let spans = &value["resourceSpans"][0]["scopeSpans"][0]["spans"];
        assert_eq!(spans[0]["name"], "RUN astrarium");
    }
}
