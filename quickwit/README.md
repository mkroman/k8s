# Quickwit

Quickwit stores logs and traces in B2-backed indexes. The Helm values in
`values.yaml` manage the Kubernetes log and Traefik access-log indexes through
local bootstrap templates driven by `seed.indexes`; the upstream chart's
`bootstrap.enabled` must remain `false`. Quickwit's OTLP log/trace indexes are
auto-created and are not declared here.

The wrapper pins `quickwit.image.tag` to `v0.9.3` because upstream chart
`0.8.17` still defaults to its `v0.8.2` appVersion and no chart release has been
cut for Quickwit 0.9. The explicit image block is also what lets Renovate's
helm-values manager track `quickwit/quickwit` Docker releases; Renovate only
tracks the Helm chart dependency version and cannot see the appVersion inside
the upstream chart.

## Upgrading to 0.9

Quickwit 0.9 migrates the PostgreSQL metastore schema on first start and does
not support mixed 0.8/0.9 clusters. Back up the metastore, then stop all 0.8.x
nodes before any 0.9.x node starts; rolling back requires restoring the
metastore backup. Quickwit 0.9 makes Ingest V2 the default for
`/api/v1/<index>/ingest`, so the configured `ingest_api.content_length_limit`
still bounds Vector's batches. The 0.9 releases also include the 0.9.1, 0.9.2,
and 0.9.3 security fixes.

The auto-created OTLP indexes are `otel-logs-v0_9` and `otel-traces-v0_9` in
Quickwit 0.9 (they were `v0_7` in 0.8). Existing v0_7 splits remain in B2; the
Grafana traces datasource queries `otel-traces-v0_*` so old and new traces stay
visible.

The upstream bootstrap job is disabled because it derives its Job name from the
index ID without sanitizing it; managed index IDs contain underscores, which
are invalid in Kubernetes object names. `templates/configmap-bootstrap.yaml`
and `templates/job-create-indices.yaml` render the equivalent ConfigMap and Jobs
with RFC 1123-safe Job names while keeping the index IDs unchanged.

## Indexes

| Index | Producer | Retention |
| --- | --- | --- |
| `vector-kubernetes_logs-v0_2` | Vector agent/aggregator JSON ingest | 30 days |
| `traefik-access_logs-v0_1` | Vector aggregator normalized JSON ingest | 30 days |

Both mappings are managed here and created by the bootstrap jobs. The old
Kubernetes logs `v0_1` index is left untouched for its existing retention
period. The access-log index uses nested `object` fields aligned with
OpenTelemetry names; see [`docs/quickwit-access-log-schema.md`](../docs/quickwit-access-log-schema.md)
for the mapping decisions, query examples, and conformance notes. Quickwit
index configuration (mapping, retention, and indexing settings) is immutable
after creation; the bootstrap jobs describe-or-create and do not update an
existing index, so changes require a new versioned index and cutover.

## Security and networking

Quickwit pods run with a hardened context compatible with the restricted Pod
Security Standard (non-root UID 1005, `RuntimeDefault` seccomp, no privilege
escalation, all capabilities dropped), and `quickwit-prod` enforces that
standard. The bootstrap Jobs additionally use a read-only root filesystem, a
writable `/tmp` emptyDir, disabled service-account token mounts, explicit
cluster-endpoint arguments rendered into the command, and no longer inherit the
B2 secret (`environmentFrom`); only the running Quickwit roles need storage
credentials.

The bootstrap Jobs are PostSync hooks whose names include a checksum of their
command, index configs, image, and security context. The bootstrap ConfigMap
carries the same `quickwit.uplink.io/bootstrap-checksum` annotation. Because
Argo CD excludes hook resources from the normal diff, the annotation ensures a
bootstrap template change (not just an index-config change) marks the Quickwit
Application out of sync and reruns the hook; the checksum Job name also avoids
a previously failed fixed-name hook blocking the new run. The rendered Job
command was verified against Quickwit 0.9.3's CLI and the managed index configs
were exercised against a local Quickwit 0.9.3 instance.

The node config raises `ingest_api.content_length_limit` to 16 MiB so Vector's
4 MiB batch estimate has ample room for JSON escaping and newline framing;
Quickwit's default 10 MiB limit could otherwise return a non-retryable 413 and
discard an entire batched request.

`templates/networkpolicy.yaml` renders three ingress-only NetworkPolicies:

- all Quickwit pods accept intra-namespace RPC/HTTP/gossip traffic and
  Prometheus scrapes (`monitoring` namespace, port 7280 `/metrics`);
- the indexer accepts TCP 7280 only from Vector aggregator pods in `vector`;
- the searcher accepts TCP 7280 only from Grafana pods in `grafana`.

Egress to Postgres/B2 and other cluster services is unchanged. The direct
Quickwit OTLP endpoints above are intended for Vector, not arbitrary pods;
applications should send OTLP to the Vector agent/aggregator. Quickwit's REST
API remains unauthenticated inside that allowed set; see the pipeline docs for
the plaintext/transport risk and storage verification checklist.

## OTLP endpoints

The Quickwit indexer service exposes:

- OTLP/HTTP: `http://quickwit-indexer.quickwit-prod.svc.cluster.local:7280/api/v1/otlp/v1/traces`
- OTLP/HTTP logs: `http://quickwit-indexer.quickwit-prod.svc.cluster.local:7280/api/v1/otlp/v1/logs`
- OTLP/gRPC: `quickwit-indexer.quickwit-prod.svc.cluster.local:7281`

Quickwit 0.9.3 accepts **binary OTLP protobuf** over HTTP. Do not send JSON or
newline-delimited JSON to these paths.

## OTLP indexes

Quickwit 0.9.3 auto-creates the OTLP log and trace indexes (`otel-logs-v0_9`
and `otel-traces-v0_9`) when the OTLP endpoint starts. They are not declared in
`values.yaml`; this repository does not own their mappings or retention. Vector
posts to the OTLP endpoints and Quickwit routes the data to its own indexes.

## Grafana

The Quickwit datasource `0.6.3` supports log and trace search. The
`grafana/templates/configmap.datasources.yaml` manifest provisions three
datasources from GitOps:

- `quickwit-prod` (logs, `vector-kubernetes_logs-v0_2`)
- `quickwit-traces` (Quickwit's auto-created OTLP trace index)
- `quickwit-traefik-access` (Traefik access logs, `traefik-access_logs-v0_1`)

The log and trace datasources are cross-linked through the plugin's
`tracesDatasourceUid` / `logsDatasourceUid` fields. The access-log datasource
uses `url.path` as its display field because that schema has no duplicate
`message` column.

The Jaeger-compatible API is also available on the searcher for Quickwit's
auto-created trace index:

```text
http://quickwit-searcher.quickwit-prod.svc.cluster.local:7280/api/v1/<quickwit-auto-trace-index>/jaeger
```
