# Vector

Vector runs as two roles:

- **Agent** (`values-agent.yaml`): a DaemonSet on every node, including
  control-plane nodes. It tails Kubernetes container logs, accepts node-local
  OTLP logs/traces, exposes host and Vector metrics locally, and forwards logs
  to the aggregator.
- **Aggregator** (`values-aggregator.yaml`): a single durable StatefulSet. It
  accepts logs from agents and OTLP logs/traces from applications, then writes
  them to Quickwit.

## Data flow

```text
Kubernetes container logs
  agent kubernetes_logs -> aggregator:6000 -> Quickwit JSON ingest
                                             vector-kubernetes_logs-v0_2

OTLP logs / traces (same node)
  application -> vector-agent:4317/4318 -> aggregator:4318 OTLP
                                        -> Quickwit OTLP/HTTP
                                        -> Quickwit auto-created OTLP indexes

OTLP logs / traces (direct)
  application -> vector-aggregator:4317/4318 -> Quickwit OTLP/HTTP
                                             -> Quickwit auto-created OTLP indexes

Traefik access logs (direct)
  Traefik accessLog OTLP -> aggregator:4328 -> normalize_traefik_access VRL
                           -> Quickwit JSON ingest
                           -> traefik-access_logs-v0_1
```

Host and Vector metrics are **not** sent to the aggregator. Each agent exposes
them on `:9090` and Prometheus scrapes the agent Pods directly. This avoids
shipping hundreds of events per second across the cluster only to discard them.

## OTLP endpoints

Applications can send OTLP to either endpoint:

**Same-node agent (recommended for node locality)**

The agent Service uses `internalTrafficPolicy: Local`, so the connection
terminates on the agent running on the application's node.

- gRPC: `vector-agent.vector.svc.cluster.local:4317`
- HTTP: `http://vector-agent.vector.svc.cluster.local:4318`

**Aggregator (direct, cluster-wide)**

- gRPC: `vector-aggregator.vector.svc.cluster.local:4317`
- HTTP: `http://vector-aggregator.vector.svc.cluster.local:4318`

Example environment variables for the node-local path:

```text
OTEL_EXPORTER_OTLP_ENDPOINT=http://vector-agent.vector.svc.cluster.local:4318
OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf
# or
OTEL_EXPORTER_OTLP_ENDPOINT=http://vector-agent.vector.svc.cluster.local:4317
OTEL_EXPORTER_OTLP_PROTOCOL=grpc
```

Set resource attributes at the application or collector so traces carry useful
identity:

```text
OTEL_RESOURCE_ATTRIBUTES=service.name=my-service,service.version=1.2.3,deployment.environment.name=prod,k8s.cluster.name=rwx
```

## Durable aggregator

The aggregator is an `Aggregator` StatefulSet with a 20 GiB PVC and disk
buffers for all four Quickwit sinks (8 GiB Kubernetes logs, 3 GiB other OTLP
logs, 3 GiB OTLP traces, 2 GiB Traefik access logs). In-flight logs and traces
survive an aggregator restart, and acknowledgements are enabled on the four
Quickwit-backed and agent-to-aggregator OTLP sinks. Retries use Vector's
unlimited default so an outage fills the buffers and applies backpressure
rather than dropping batches after a short retry cap; the Traefik sink also
retries 404, 408, 429, and every 500–599 response while its index is
bootstrapping or failing. Both JSON ingest sinks cap batches at 4 MiB and 1000
events so serialization overhead cannot exceed Quickwit's 16 MiB ingest body
limit and trigger a non-retryable 413 that drops the whole batch. The PVC
template stays 20 GiB because StatefulSet `volumeClaimTemplates` are immutable;
the 16 GiB of buffers leave 4 GiB of headroom.

## Network and container hardening

Both releases create ingress-only NetworkPolicies:

- Agent: OTLP clients may reach `:4317`/`:4318`; only Prometheus in the
  `monitoring` namespace may reach `:9090`.
- Aggregator: only agent pods may reach `:6000`; generic OTLP clients may
  reach `:4317`/`:4318`; only Traefik pods in the `traefik` namespace may
  reach the dedicated access-log listener `:4328`; Prometheus may reach
  `:9090`. The unused Traefik OTLP gRPC listener binds only to pod loopback
  (`127.0.0.1:4327`) and is not exposed. The Vector API on `:8686` is not
  exposed to pod traffic. Quickwit's own NetworkPolicy restricts its indexer to
  the Vector aggregator and its searcher to Grafana; see
  [`quickwit/README.md`](../quickwit/README.md).

Containers run with a read-only root filesystem, no privilege escalation, all
Linux capabilities dropped, and the `RuntimeDefault` seccomp profile. The
aggregator runs as UID/GID 1000 with an `fsGroup` on its PVC. The agent remains
root because it reads host log paths and writes the hostPath checkpoint
directory, but it still drops all capabilities.

## Metrics

The upstream Vector chart's PodMonitor is enabled for both releases:

- job `vector-agent` (via `jobLabel: app.kubernetes.io/instance`)
- job `vector-aggregator`

Prometheus scrapes `:9090/metrics` on both roles. A `PrometheusRule` is
rendered by the aggregator release only (see
`templates/prometheusrule.yaml`), covering both jobs:

- Vector and Quickwit target down
- component errors and unintentional discarded events
- disk-buffer utilization above 80% and 95%
- Traefik traffic without access-log sends
- Quickwit access-index rejection and indexing stalls

Both the agent and aggregator set `expire_metrics_secs: 600` so high-cardinality
`kubernetes_logs` series from short-lived pods do not accumulate in Vector
memory or Prometheus forever, and so sparse aggregator counters (such as
`normalize_traefik_access` discarded events) do not expire and reset between
occasional events. The expiry stays well above the 30s scrape interval and the
5m alert lookbacks. The agent also sets
`kubernetes_logs.glob_minimum_cooldown_ms: 30000` (down from the 60s default)
so newly created short-lived pod log files are discovered sooner without the
overhead of a 10s filesystem/checksum scan interval.

The alert definitions and thresholds are in
[`docs/grafana-monitoring.md`](../docs/grafana-monitoring.md). Vector routing,
VRL and buffering are documented in
[`docs/vector-access-log-pipeline.md`](../docs/vector-access-log-pipeline.md).

> The upstream PodMonitor uses `jobLabel: app.kubernetes.io/instance`, so the
> job names are `vector-agent` and `vector-aggregator`. This replaces the old
> `vector/vector-agent` / `vector/vector-aggregator` job names; update any
> external alerts that matched the old names.

## E2E

`values-kind.yaml` only overrides the kind StorageClass and enables a PostSync
OTLP smoke probe. The probe sends one log and one trace to the agent Service,
then asserts non-zero OTLP metrics on both the agent and aggregator. The
`vector-agent` e2e app depends on `vector-aggregator` so the full hop is
exercised.

## Notes

- The agent accepts OTLP on `:4317`/`:4318` and forwards logs/traces to the
  aggregator as OTLP. The aggregator remains the direct cluster-wide OTLP
  endpoint as well. The agent-to-aggregator Vector sink address uses an
  explicit `http://` scheme because Vector 0.64 defaults schemeless addresses
  to HTTPS while the aggregator source is plaintext.
- Kubernetes pod/namespace annotations are suppressed at the source to keep
  log documents small. Pod labels are still available as `kubernetes.pod_labels`
  for future normalization.
- The `vector-kubernetes_logs-v0_2` schema is intentionally managed in
  `quickwit/values.yaml`. The old `v0_1` index is left untouched for its
  existing retention period; a canonical log schema migration is a separate
  change.
- Quickwit auto-creates its OTLP log/trace indexes. They are not declared in
  the Quickwit Helm values and are not managed by this repository.
- The `traefik-access_logs-v0_1` schema is managed in `quickwit/values.yaml`
  and is separate from both the Kubernetes-log and auto-created OTLP indexes.
