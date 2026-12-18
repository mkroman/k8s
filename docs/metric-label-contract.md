# Metric label contract

This repository uses one shared label vocabulary for Prometheus, Thanos, and
Grafana. The goal is to keep platform identity separate from application- or
operator-specific concepts so exporters that legitimately use a generic label
name do not silently clobber platform labels in Thanos.

## Reserved labels

| Label | Meaning | Owner |
| --- | --- | --- |
| `cluster` | Kubernetes cluster identity, for example `rwx` | Platform (Prometheus external label / scrape target label) |
| `environment` | Deployment environment, for example `prod` | Platform |
| `region` | Optional cloud region | Platform |
| `team` | Owning team, sourced from curated namespace metadata | Platform |
| `prometheus`, `prometheus_replica` | Prometheus instance and replica identity | Prometheus Operator; keep the defaults |
| `namespace`, `pod`, `container`, `node`, `job`, `instance` | Kubernetes and Prometheus target identity | Prometheus / Kubernetes |

Application and operator concepts must use prefixed label names:

- CloudNativePG PostgreSQL cluster: `cnpg_cluster` (never `cluster`)
- Other engines/operators: `redis_cluster`, `ceph_cluster`, `rabbitmq_cluster`,
  `strimzi_io_cluster`, and so on

Avoid adding platform target labels named `service` or `namespace`; exporters
such as Traefik and Sealed Secrets already use those names for their own
resource concepts. Use `service_name`, `service_namespace`, or `workload` for
platform-level service identity instead.

## Where platform labels are applied

The production Prometheus overlay sets the platform identity in
`externalLabels` (`monitoring/prometheus/overlays/production/patches/prometheus.yaml`):

```yaml
spec:
  externalLabels:
    cluster: rwx
    environment: prod
```

External labels are attached when Prometheus talks to external systems
(federation, remote write, Alertmanager, and the Thanos sidecar block
metadata). They are **not** present in local Prometheus TSDB queries, and
Prometheus only supplies them when a series does not already have that label.

Thanos overlays block external labels onto series at query time, and those
external labels take precedence over conflicting series labels. A series that
carries the same label name as a platform external label therefore appears with
the platform value in Thanos and can collide with an exporter's own label.
Changing external labels also affects only newly uploaded blocks; existing
Thanos blocks keep the external labels stored in their metadata.

If local Prometheus recording rules or dashboards need `cluster` or
`environment`, add the same values as scrape-time target labels (for example a
default Prometheus Operator `ScrapeClass`) instead of relying on external
labels. Keep the values identical across scrape-time and external labels.

Do not set `prometheusExternalLabelName: cluster` or
`replicaExternalLabelName: cluster`; Prometheus Operator reserves those
external labels and ignores user values that collide with them.

## Resolving exporter label collisions

When an exporter emits a reserved name for a different concept, rename it at
ingestion with `metricRelabelings` on the `PodMonitor` or `ServiceMonitor`:

1. Copy the exporter value to a prefixed label.
2. Drop the old label name.

Do not use `honorLabels: true` as a workaround; it lets the scraped label win
and drops the platform target label. With the default `honorLabels: false`, adding a
conflicting scrape target label produces an `exported_<name>` label instead;
handle that case by copying `exported_<name>` to the prefixed label and dropping
only the `exported_` label.

CloudNativePG currently uses `cluster` for the PostgreSQL cluster name on
`cnpg_collector_up` and `cnpg_collector_postgres_version`.
`postgres/manifests/podmonitor.yaml` maps it to `cnpg_cluster` and drops
`cluster` so Thanos can attach the Kubernetes-cluster external label cleanly:

```yaml
metricRelabelings:
  - sourceLabels: [cluster]
    regex: (.+)
    targetLabel: cnpg_cluster
    replacement: $1
    action: replace
  - regex: cluster
    action: labeldrop
```

The CloudNativePG Grafana dashboard derives its cluster variable from the
CNPG pod names (`<cluster>-<n>`) rather than either label. That keeps the
dashboard working for historical Thanos data and independent of the
Kubernetes-cluster external label.

## Dashboards

Provisioned dashboards live under `grafana/dashboards`. They use the
`$datasource` template variable (current value `default`) and never embed a
datasource UID. Dashboard variables, recording rules, and alerts must not
assume that an application's `cluster` label means the Kubernetes cluster;
prefer prefixed application labels or stable pod/job metadata.

## Checklist for new scrape targets

- [ ] Reserve `cluster` and `environment` for platform identity.
- [ ] Prefix application/operator cluster, service, and similar domain labels.
- [ ] Add scrape-time platform labels if local queries or rules need them.
- [ ] Rename conflicting exporter labels with `metricRelabelings` (copy, then
      drop).
- [ ] Check dashboards and alerts for unintended label assumptions.
- [ ] Use `$datasource` in provisioned Grafana dashboards and validate with
      `python3 hack/ci/validate-dashboards.py`.
