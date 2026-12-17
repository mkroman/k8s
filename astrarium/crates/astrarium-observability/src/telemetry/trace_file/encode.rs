//! Pure OTLP JSON encoding for trace files.
//!
//! The exporter serializes spans as the OTLP JSON document Jaeger UI and other
//! OTLP-aware viewers accept: trace and span IDs are lowercase hex, 64-bit
//! timestamps and integer attributes are decimal strings, and attributes use
//! the standard `stringValue`/`intValue`/... encoding.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use opentelemetry::trace::{SpanId, SpanKind, Status};
use opentelemetry::{KeyValue, Value};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::SpanData;
use serde_json::{Value as JsonValue, json};

/// Encodes `spans` and `resource` as one OTLP JSON `resourceSpans` document.
#[must_use]
pub(super) fn to_json(resource: &Resource, spans: &[SpanData]) -> JsonValue {
    let mut scopes: BTreeMap<(String, Option<String>), Vec<JsonValue>> = BTreeMap::new();
    for span in spans {
        let scope = span.instrumentation_scope.name().to_owned();
        let version = span.instrumentation_scope.version().map(ToOwned::to_owned);
        scopes
            .entry((scope, version))
            .or_default()
            .push(span_json(span));
    }

    let scope_spans: Vec<JsonValue> = scopes
        .into_iter()
        .map(|((name, version), spans)| {
            let mut scope = json!({"name": name});
            if let Some(version) = version {
                scope["version"] = JsonValue::String(version);
            }
            json!({"scope": scope, "spans": spans})
        })
        .collect();

    json!({
        "resourceSpans": [{
            "resource": {
                "attributes": resource_attributes(resource),
            },
            "scopeSpans": scope_spans,
        }]
    })
}

fn resource_attributes(resource: &Resource) -> Vec<JsonValue> {
    resource
        .iter()
        .map(|(key, value)| attribute(key.as_str(), value))
        .collect()
}

fn span_json(span: &SpanData) -> JsonValue {
    let mut value = json!({
        "traceId": span.span_context.trace_id().to_string(),
        "spanId": span.span_context.span_id().to_string(),
        "name": span.name,
        "kind": span_kind(&span.span_kind),
        "startTimeUnixNano": unix_nanos(span.start_time),
        "endTimeUnixNano": unix_nanos(span.end_time),
        "attributes": span
            .attributes
            .iter()
            .map(attribute_value)
            .collect::<Vec<_>>(),
    });

    if span.parent_span_id != SpanId::INVALID {
        value["parentSpanId"] = JsonValue::String(span.parent_span_id.to_string());
    }
    if !span.events.is_empty() {
        value["events"] = JsonValue::Array(
            span.events
                .iter()
                .map(|event| {
                    json!({
                        "timeUnixNano": unix_nanos(event.timestamp),
                        "name": event.name,
                        "attributes": event
                            .attributes
                            .iter()
                            .map(attribute_value)
                            .collect::<Vec<_>>(),
                    })
                })
                .collect(),
        );
    }
    match &span.status {
        Status::Unset => {}
        Status::Ok => {
            value["status"] = json!({"code": 1});
        }
        Status::Error { description } => {
            value["status"] = json!({"code": 2, "message": description});
        }
    }
    value
}

fn attribute_value(pair: &KeyValue) -> JsonValue {
    attribute(pair.key.as_str(), &pair.value)
}

fn attribute(key: &str, value: &Value) -> JsonValue {
    let value = match value {
        Value::Bool(value) => json!({"boolValue": value}),
        Value::I64(value) => json!({"intValue": value.to_string()}),
        Value::F64(value) => json!({"doubleValue": value}),
        Value::String(value) => json!({"stringValue": value.as_str()}),
        // OTLP has a structured array value; the Jaeger upload parser accepts
        // the string form too, and arrays are rare on Astrarium spans.
        Value::Array(value) => json!({"stringValue": value.to_string()}),
        _ => json!({"stringValue": value.to_string()}),
    };
    json!({"key": key, "value": value})
}

const fn span_kind(kind: &SpanKind) -> u8 {
    match kind {
        SpanKind::Internal => 1,
        SpanKind::Server => 2,
        SpanKind::Client => 3,
        SpanKind::Producer => 4,
        SpanKind::Consumer => 5,
    }
}

fn unix_nanos(time: SystemTime) -> String {
    time.duration_since(UNIX_EPOCH).map_or_else(
        |_| "0".to_owned(),
        |duration| duration.as_nanos().to_string(),
    )
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::time::{Duration, UNIX_EPOCH};

    use opentelemetry::trace::{
        Event, SpanContext, SpanId, SpanKind, Status, TraceFlags, TraceId, TraceState,
    };
    use opentelemetry::{InstrumentationScope, KeyValue};
    use opentelemetry_sdk::Resource;
    use opentelemetry_sdk::trace::{SpanData, SpanEvents, SpanLinks};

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
    fn writes_otlp_json_with_hex_ids_and_integer_strings() {
        let resource = Resource::builder().with_service_name("astrarium").build();
        let document = super::to_json(&resource, &[span()]);
        let spans = &document["resourceSpans"][0]["scopeSpans"][0]["spans"];
        assert_eq!(spans[0]["traceId"], "01010101010101010101010101010101");
        assert_eq!(spans[0]["spanId"], "0202020202020202");
        assert_eq!(spans[0]["startTimeUnixNano"], "1000");
        assert_eq!(spans[0]["kind"], 2);
        let attributes = document["resourceSpans"][0]["resource"]["attributes"]
            .as_array()
            .expect("resource attributes");
        assert!(attributes.iter().any(|attribute| {
            attribute["key"] == "service.name" && attribute["value"]["stringValue"] == "astrarium"
        }));
        assert_eq!(
            document["resourceSpans"][0]["scopeSpans"][0]["scope"]["name"],
            "astrarium"
        );
    }

    #[test]
    fn groups_spans_by_scope_and_encodes_status_events_and_attributes() {
        let resource = Resource::builder().with_service_name("astrarium").build();
        let mut error = span();
        error.parent_span_id = SpanId::from_bytes([3; 8]);
        error.status = Status::error("boom");
        error.attributes = vec![
            KeyValue::new("attempt", 3_i64),
            KeyValue::new("ratio", 0.5_f64),
            KeyValue::new("enabled", true),
        ];
        let mut events = SpanEvents::default();
        events.events.push(Event::new(
            "phase",
            UNIX_EPOCH + Duration::from_nanos(1_500),
            vec![KeyValue::new("phase.name", "wait")],
            0,
        ));
        error.events = events;
        let mut other = span();
        other.instrumentation_scope = InstrumentationScope::builder("other")
            .with_version("1.2.3")
            .build();

        let document = super::to_json(&resource, &[error, other]);
        let scopes = document["resourceSpans"][0]["scopeSpans"]
            .as_array()
            .expect("scope spans");
        assert_eq!(scopes.len(), 2);
        assert_eq!(scopes[0]["scope"]["name"], "astrarium");
        assert_eq!(scopes[1]["scope"]["name"], "other");
        assert_eq!(scopes[1]["scope"]["version"], "1.2.3");

        let encoded = &scopes[0]["spans"][0];
        assert_eq!(encoded["parentSpanId"], "0303030303030303");
        assert_eq!(encoded["status"]["code"], 2);
        assert_eq!(encoded["status"]["message"], "boom");
        assert_eq!(encoded["attributes"][0]["value"]["intValue"], "3");
        assert_eq!(encoded["attributes"][1]["value"]["doubleValue"], 0.5);
        assert_eq!(encoded["attributes"][2]["value"]["boolValue"], true);
        assert_eq!(encoded["events"][0]["timeUnixNano"], "1500");
        assert_eq!(encoded["events"][0]["name"], "phase");
        assert_eq!(
            encoded["events"][0]["attributes"][0]["value"]["stringValue"],
            "wait"
        );
    }
}
