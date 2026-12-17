//! Span construction and outcome recording.
//!
//! Span names and attribute keys are part of the trace contract. Callers must
//! only pass bounded names, run IDs and error classes.

#[cfg(feature = "otel")]
use opentelemetry::trace::Status;
use tracing::Span;

use super::outcome::{ErrorType, RunResult};

/// The root span of one Astrarium run.
///
/// The span is named `RUN astrarium`, has OpenTelemetry kind `SERVER` and
/// follows the CI/CD pipeline conventions. Keep the handle alive for the run;
/// record the result once, before shutdown.
#[derive(Clone, Debug)]
pub struct RunSpan {
    span: Span,
}

impl RunSpan {
    /// Creates the root run span.
    ///
    /// `pipeline` is the suite name from the manifest; `run_id` is the unique
    /// run identifier used for `service.instance.id`.
    #[must_use]
    pub fn start(pipeline: &str, run_id: &str) -> Self {
        let span = tracing::info_span!(
            "RUN astrarium",
            otel.kind = "server",
            cicd.pipeline.name = pipeline,
            cicd.pipeline.run.id = run_id,
            cicd.pipeline.action.name = "RUN",
            cicd.pipeline.result = tracing::field::Empty,
            error.type = tracing::field::Empty,
        );
        Self { span }
    }

    /// Returns the underlying tracing span.
    #[must_use]
    pub const fn span(&self) -> &Span {
        &self.span
    }

    /// Records the final pipeline result.
    pub fn record_result(&self, result: RunResult) {
        self.span.record("cicd.pipeline.result", result.as_str());
    }

    /// Records a low-cardinality error class and marks the span as failed.
    pub fn record_error(&self, error_type: ErrorType) {
        #[cfg(feature = "otel")]
        use tracing_opentelemetry::OpenTelemetrySpanExt as _;

        self.span.record("error.type", error_type.as_str());
        #[cfg(feature = "otel")]
        self.span.set_status(Status::error(error_type.as_str()));
    }
}

/// Creates a low-cardinality task span.
///
/// `task` is a stable verb-and-object name such as `apply application` or
/// `wait application`; the `OTel` span name is set to it through `otel.name`.
/// `task_run_id` may be high-cardinality because it is an attribute.
///
/// `phase` and `app` are recorded under `astrarium.*`. Do not pass error
/// messages, command output or Secret values.
#[must_use]
pub fn task_span(task: &str, task_run_id: &str, app: Option<&str>, phase: &str) -> Span {
    app.map_or_else(
        || {
            tracing::info_span!(
                "astrarium.task",
                otel.kind = "internal",
                otel.name = task,
                cicd.pipeline.task.name = task,
                cicd.pipeline.task.run.id = task_run_id,
                cicd.pipeline.task.run.result = tracing::field::Empty,
                error.type = tracing::field::Empty,
                astrarium.phase = phase,
            )
        },
        |app| {
            tracing::info_span!(
                "astrarium.task",
                otel.kind = "internal",
                otel.name = task,
                cicd.pipeline.task.name = task,
                cicd.pipeline.task.run.id = task_run_id,
                cicd.pipeline.task.run.result = tracing::field::Empty,
                error.type = tracing::field::Empty,
                astrarium.app.name = app,
                astrarium.phase = phase,
            )
        },
    )
}

/// Records a task's final result.
pub fn record_task_result(span: &Span, result: RunResult) {
    span.record("cicd.pipeline.task.run.result", result.as_str());
}

/// Records a low-cardinality task error and marks the span as failed.
pub fn record_task_error(span: &Span, error_type: ErrorType) {
    #[cfg(feature = "otel")]
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;

    span.record("error.type", error_type.as_str());
    #[cfg(feature = "otel")]
    span.set_status(Status::error(error_type.as_str()));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fmt::Debug;
    use std::sync::{Arc, Mutex};

    use tracing::Subscriber;
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
    use tracing_subscriber::registry::LookupSpan;

    use super::*;

    #[derive(Clone, Default)]
    struct CaptureLayer {
        spans: Arc<Mutex<Vec<CapturedSpan>>>,
    }

    #[derive(Clone, Debug)]
    struct CapturedSpan {
        id: Id,
        name: String,
        fields: BTreeMap<String, String>,
    }

    impl<S> Layer<S> for CaptureLayer
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
    {
        fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, _context: Context<'_, S>) {
            let mut fields = BTreeMap::new();
            attributes.record(&mut FieldVisitor {
                fields: &mut fields,
            });
            self.spans
                .lock()
                .expect("captured spans")
                .push(CapturedSpan {
                    id: id.clone(),
                    name: attributes.metadata().name().to_owned(),
                    fields,
                });
        }

        fn on_record(&self, id: &Id, values: &Record<'_>, _context: Context<'_, S>) {
            let mut fields = BTreeMap::new();
            values.record(&mut FieldVisitor {
                fields: &mut fields,
            });
            let mut spans = self.spans.lock().expect("captured spans");
            let Some(span) = spans.iter_mut().find(|span| span.id == *id) else {
                return;
            };
            span.fields.extend(fields);
            drop(spans);
        }
    }

    struct FieldVisitor<'fields> {
        fields: &'fields mut BTreeMap<String, String>,
    }

    impl Visit for FieldVisitor<'_> {
        fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
            self.fields
                .insert(field.name().to_owned(), format!("{value:?}"));
        }

        fn record_str(&mut self, field: &Field, value: &str) {
            self.fields
                .insert(field.name().to_owned(), value.to_owned());
        }
    }

    impl CaptureLayer {
        fn render(&self) -> String {
            let spans = self.spans.lock().expect("captured spans");
            let mut output = String::new();
            for span in spans.iter() {
                output.push_str("span ");
                output.push_str(&span.name);
                output.push('\n');
                for (key, value) in &span.fields {
                    output.push_str("  ");
                    output.push_str(key);
                    output.push_str(" = ");
                    output.push_str(value);
                    output.push('\n');
                }
            }
            drop(spans);
            output
        }
    }

    #[test]
    fn pipeline_and_task_spans_have_the_expected_names_and_attributes() {
        let capture = CaptureLayer::default();
        let subscriber = tracing_subscriber::registry().with(capture.clone());
        tracing::subscriber::with_default(subscriber, || {
            let run = RunSpan::start("k8s-home-lab", "run-1");
            run.record_result(RunResult::Failure);
            run.record_error(ErrorType::Kubernetes);

            let task = task_span("wait application", "run-1/alpha", Some("alpha"), "wait");
            record_task_result(&task, RunResult::Success);

            let probe = task_span("run probe", "run-1/alpha/probe", Some("alpha"), "probe");
            record_task_result(&probe, RunResult::Failure);
            record_task_error(&probe, ErrorType::Probe);
        });

        assert_eq!(
            capture.render(),
            "\
span RUN astrarium
  cicd.pipeline.action.name = RUN
  cicd.pipeline.name = k8s-home-lab
  cicd.pipeline.result = failure
  cicd.pipeline.run.id = run-1
  error.type = astrarium.kubernetes
  otel.kind = server
span astrarium.task
  astrarium.app.name = alpha
  astrarium.phase = wait
  cicd.pipeline.task.name = wait application
  cicd.pipeline.task.run.id = run-1/alpha
  cicd.pipeline.task.run.result = success
  otel.kind = internal
  otel.name = wait application
span astrarium.task
  astrarium.app.name = alpha
  astrarium.phase = probe
  cicd.pipeline.task.name = run probe
  cicd.pipeline.task.run.id = run-1/alpha/probe
  cicd.pipeline.task.run.result = failure
  error.type = astrarium.probe
  otel.kind = internal
  otel.name = run probe
"
        );
    }

    #[test]
    fn task_span_without_an_app_records_no_app_attribute() {
        let capture = CaptureLayer::default();
        let subscriber = tracing_subscriber::registry().with(capture.clone());
        tracing::subscriber::with_default(subscriber, || {
            let task = task_span("run probe", "run-1/probe", None, "probe");
            record_task_result(&task, RunResult::Skip);
        });

        assert_eq!(
            capture.render(),
            "\
span astrarium.task
  astrarium.phase = probe
  cicd.pipeline.task.name = run probe
  cicd.pipeline.task.run.id = run-1/probe
  cicd.pipeline.task.run.result = skip
  otel.kind = internal
  otel.name = run probe
"
        );
    }
}
