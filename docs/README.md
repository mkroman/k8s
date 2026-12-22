# Operations documentation

These guides explain the cross-application observability plumbing that is not
owned by a single Helm chart README.

| Guide | What it covers |
| --- | --- |
| [Traefik access-log pipeline](traefik-access-log-pipeline.md) | The end-to-end path from Traefik to Quickwit, Traefik OTLP settings, privacy choices, buffering, and failure modes |
| [Quickwit access-log schema](quickwit-access-log-schema.md) | The nested index mapping, OpenTelemetry alignment, units, retention, and query examples |
| [Vector access-log pipeline](vector-access-log-pipeline.md) | OTLP routing, the VRL normalization contract, data-quality rules, disk buffering, and pipeline health alerts |
| [Grafana monitoring](grafana-monitoring.md) | Folder-organized dashboards (observability, platform, networking, data, home), datasources, and alert rules |
| [Metric label contract](metric-label-contract.md) | Reserved platform labels, avoiding exporter collisions, relabeling rules, and dashboard conventions for Prometheus/Thanos/Grafana |
| [Platform baseline alert rules](../monitoring/prometheus/rules/README.md) | Production-only PrometheusRules for alerting pipeline liveness, Longhorn, cert-manager, PostgreSQL, Argo CD, Prometheus/Thanos, Redis, and NATS |
| [Vector and VRL best practices](vector-vrl-best-practices.md) | Knowledge base from official docs, production articles, success stories, and VRL optimization/refactoring research for maintainable/performant VRL and Vector configuration |

```mermaid
flowchart LR
    T["Traefik<br/>accessLog + OTLP"] -->|"OTLP/HTTP :4328"| V["Vector aggregator"]
    V -->|"native OTLP log attributes"| N["VRL normalize"]
    N -->|"NDJSON / HTTP"| Q[("Quickwit<br/>traefik-access_logs-v0_1")]
    Q -->|"searcher"| B[("B2 / S3")]
    Q --> G["Grafana<br/>Quickwit datasource"]
    V -->|"Prometheus metrics"| P["Prometheus"]
    T -->|"Prometheus metrics"| P
    Q -->|"Prometheus metrics"| P
    P --> G
```

Kubernetes container logs and generic OTLP logs/traces keep their existing
Quickwit index endpoints, while the same release updates agent operational
settings (metric expiry, log discovery cooldown, flat OTLP sink configuration)
and existing OTLP sinks (native log decoding, acknowledgements, and 3 GiB
buffers). Traefik access logs are a separate, schema-managed dataset rather
than additional documents in the generic Kubernetes-log or auto-created
OTel-log indexes.

## Source-of-truth files

- [`traefik/values.yaml`](../traefik/values.yaml): access-log allowlist, OTLP
  endpoint, Prometheus labels/buckets, and Traefik alert rules.
- [`vector/values-aggregator.yaml`](../vector/values-aggregator.yaml):
  dedicated Traefik OTLP source, VRL normalizer, Quickwit sink, disk buffer,
  and log-pipeline alert rules.
- [`vector/templates/prometheusrule.yaml`](../vector/templates/prometheusrule.yaml):
  renders the Vector/Quickwit alert rules on the aggregator release only.
- [`quickwit/values.yaml`](../quickwit/values.yaml): nested access-log index
  mapping and retention.
- [`grafana/templates/configmap.datasources.yaml`](../grafana/templates/configmap.datasources.yaml):
  Quickwit access-log datasource.
- [`grafana/dashboards`](../grafana/dashboards): provisioned dashboards.
- [`hack/ci/test-vector-config.py`](../hack/ci/test-vector-config.py): Vector,
  Quickwit, Traefik, and pipeline contract checks, including VRL fixtures.
- [`hack/ci/validate-dashboards.py`](../hack/ci/validate-dashboards.py):
  portable datasource and panel validation for dashboards.
