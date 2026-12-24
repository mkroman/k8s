# Traefik access-log pipeline

## Architecture

Traefik emits one OTLP log record per request to a dedicated HTTP listener on
the Vector aggregator. Vector normalizes that stream into the managed
access-log schema and writes NDJSON to a dedicated Quickwit index. Generic
application OTLP logs and traces use the existing 4317/4318 listener.

```mermaid
sequenceDiagram
    participant C as Client
    participant T as Traefik (3 replicas)
    participant V as Vector aggregator
    participant Q as Quickwit indexer
    participant S as Quickwit searcher / B2

    C->>T: HTTP request
    T->>V: OTLP/HTTP :4328/v1/logs, service.name=traefik-access
    Note over T,V: Dedicated listener; OTLP access logs disable stdout access-log output by default
    V->>V: VRL normalize_traefik_access
    V->>Q: POST /api/v1/traefik-access_logs-v0_1/ingest
    Q-->>V: 2xx acknowledgement
    Q->>S: publish split to object storage
```

The pipeline deliberately leaves two existing paths alone:

- Traefik process logs remain JSON on stdout and continue to be collected by
  the node-local Vector agents into `vector-kubernetes_logs-v0_2`.
- Other applications' OTLP logs and traces continue to Quickwit's OTLP
  endpoints. The generic OTLP source decodes logs natively and preserves trace
  OTLP shape; the OTLP sink converts native logs back to OTLP for Quickwit.

The access-log index is **not** Quickwit's auto-created `otel-logs-v0_9`
index. That index stores `body` and `attributes` as opaque JSON, has no
managed retention policy, and cannot provide the typed, fast leaves needed for
access-log queries and aggregations. Vector therefore normalizes the OTLP
event and uses Quickwit's JSON ingest API into the managed index.

## Traefik logging choices

### OTLP rather than stdout

[`traefik/values.yaml`](../traefik/values.yaml) enables `accessLog` with the
OTLP HTTP exporter and `experimental.otlpLogs: true`.

- `accessLog.otlp.enabled: true` and `accessLog.otlp.http.enabled: true` are
  required by the Traefik Helm chart in addition to `accessLog.enabled: true`.
- When OTLP is configured, Traefik disables stdout access logs unless
  `accessLog.dualOutput: true` is set. Dual output stays false: enabling it
  would duplicate every access record into the Kubernetes container-log
  pipeline.
- The OTLP exporter is a separate compatibility surface from Traefik's JSON
  access log formatter. The formatter still creates a JSON body, but Vector
  discards that body and consumes the typed OTLP attributes instead.
- `accessLog.otlp.serviceName: traefik-access` identifies the stream and is
  stored as `service.name`. Traefik also attaches Kubernetes resource
  attributes (`k8s.namespace.name`, `k8s.pod.name`) automatically.
- The endpoint is the aggregator's dedicated port `:4328/v1/logs`. A
  NetworkPolicy admits that port only from Traefik pods in the `traefik`
  namespace. This prevents other pods from forging access records through
  generic OTLP ingress and keeps access-log backpressure off the generic OTLP
  log path.
- `bufferingSize: 10000` moves log formatting and export off the request path
  into Traefik's access-log goroutine. It is backpressure, not a durable disk
  buffer: Vector provides the durable hop.

### Field allowlist and privacy

The source is configured with `fields.defaultMode: drop` and an explicit keep
list. Only fields that the Vector normalizer maps are sent:

| Traefik field | Destination | Why it is kept |
| --- | --- | --- |
| `ClientAddr` | `client.address` | Actual TCP peer; trusted at this edge (optional if missing/invalid) |
| `RequestMethod` | `http.request.method` / `http.request.method_original` | OTel method normalization |
| `RequestHost`, `RequestPort` | `server.address`, `server.port` | Request authority |
| `RequestPath` | `url.path`, `url.query` | Path and query analysis |
| `RequestProtocol`, `RequestScheme` | `network.protocol.version`, `url.scheme` | Protocol metadata |
| `RequestContentSize`, `DownstreamContentSize` | `http.request.body.size`, `http.response.body.size` | Payload sizes |
| `DownstreamStatus`, `OriginStatus` | `http.response.status_code`, `traefik.origin_status_code` | Client and backend outcome (hijacked WebSocket `DownstreamStatus: 0` maps to `101` Switching Protocols; non-numeric or out-of-range status values abort, and `OriginStatus` outside 100–999 is omitted) |
| `Duration` | `http.server.request.duration` | Request duration in seconds; negative values from a backward wall-clock step clamp to 0 |
| `RetryAttempts` | `traefik.retry_attempts` | Backend retry visibility |
| `TLSVersion` | `tls.protocol.version` | TLS metadata |
| `RouterName`, `ServiceName`, `entryPointName` | `traefik.router`, `traefik.service`, `traefik.entrypoint` | Routing dimensions |
| `trace_id`, `span_id` | `trace_id`, `span_id` | Trace correlation when tracing is enabled |

Headers default to `drop`. Only `User-Agent` is kept, and Vector stores it as
`user_agent.original`. Query parameters stay enabled so `RequestPath` includes
the query string; Vector splits it out and redacts known credential/signature
values before indexing (see [Vector access-log pipeline](vector-access-log-pipeline.md#query-redaction)).
The Traefik allowlist drops TLS client subjects, counters, and non-allowlisted
headers at the source, but query parameters travel to Vector as part of
`RequestPath` before redaction.

This means the index contains client IP addresses, User-Agent strings, and
query strings. Treat it as access-log data with a 30-day retention period, not
as anonymous telemetry. Never enable all request headers: `Authorization`,
cookies, and other credentials would leave the proxy.

### Why no Traefik filters

Traefik's `statusCodes`, `retryAttempts`, and `minDuration` filters combine as
**OR**, so setting status and duration filters together records requests that
match either condition rather than only slow errors. Filtering at the edge
also destroys request counts. The pipeline keeps all access logs and uses
dashboards and Quickwit queries for analysis. If a specific internal router
becomes noisy later, disable access logs per router with
`observability.accessLogs: false`; do not apply global sampling to a forensic
dataset.

### Failure behavior

- Traefik's OTLP client batches in memory and retries; a Traefik process crash
  can lose the final in-memory batch, and its bounded OTel SDK batch queue can
  also shed records if an exporter backlog cannot drain. This is the main
  trade-off versus stdout access logs, which kubelet persists before
  collection.
- Vector's dedicated Traefik source uses native OTLP decoding. The
  `quickwit_traefik_access_logs` HTTP sink enables acknowledgements and a disk
  buffer, so Vector acknowledges an OTLP request after events are either
  persisted to that buffer or accepted by Quickwit. A 404 response while the
  index is being bootstrapped, 408, 429, and every 500–599 response are retried;
  retries use Vector's effectively unlimited default rather than a short
  attempt cap. A long Quickwit outage fills the 2 GiB access buffer and then
  applies backpressure to Traefik's OTLP requests instead of dropping batches.
- OTLP string attributes must be valid UTF-8. A single record with invalid
  UTF-8 bytes (for example obs-text bytes in `User-Agent`) makes Vector reject
  the entire protobuf batch with HTTP 400; Traefik's exporter retries and then
  drops the batch, losing every record in it. Vector counts this as a
  `vector_component_errors_total{component_id="traefik_otel",error_type="request_failed"}`
  error and `TraefikAccessLogIngressRejected` alerts on it.
- The OTLP request method, status, and duration are still parsed and validated
  by the normalizer. Malformed values abort and drop the record (visible on
  `TraefikAccessLogNormalizationDiscarded`), while a hijacked WebSocket
  upgrade (`DownstreamStatus: 0`) is mapped to `101` and a negative duration
  from a backward clock step is clamped to `0`.
- Quickwit's indexer has a persistent volume and a 10-second commit timeout for
  this index. A successful ingest HTTP response means Quickwit accepted the
  request for processing; individual schema/parse failures are reported
  asynchronously through `docs_processed_status` and the index-errors alert,
  and publishing to B2 happens asynchronously through split commits. Verify a
  test record becomes searchable rather than treating HTTP 2xx alone as proof
  of indexing. The 10-second commit trades more small splits and merge work
  for query freshness; monitor split/merge behavior if traffic grows. Vector
  caps JSON ingest batches at 4 MiB / 1000 events and Quickwit's ingest body
  limit is 16 MiB, so a batch cannot overflow into a non-retryable 413 and drop
  records.
- The access-log sink has its own 2 GiB disk buffer. The aggregator PVC stays
  at 20 GiB (changing `volumeClaimTemplates` on an existing StatefulSet is
  immutable); buffers are budgeted at 8 GiB Kubernetes logs, 3 GiB other OTLP
  logs, 3 GiB OTLP traces, and 2 GiB access logs = 16 GiB, leaving 4 GiB of
  headroom for the data directory and filesystem overhead. The other OTLP
  buffers were reduced from 4 GiB to 3 GiB without touching the StatefulSet
  storage template.

If Traefik's experimental OTLP logs regress, the fallback is to enable JSON
access logs on stdout, parse them from the Kubernetes container-log stream in
Vector, and filter them out of the generic Kubernetes-log sink before writing
the same normalized document schema. That fallback has higher container-log
volume and needs duplicate filtering, so it is not the default.

Quickwit's REST API is not authenticated by this repository. Its NetworkPolicy
admits only intra-release Quickwit traffic, the Vector aggregator to the
indexer, Grafana to the searcher, and Prometheus scrapes on the metrics port;
this limits exposure but does not authenticate callers. Grafana access depends
on the sealed OAuth configuration in `grafana-env` and datasource permissions
in org 2—any org viewer can query the raw access-log fields, so review Grafana
membership before enabling external access. Treat the access-log index, Vector
PVC, and B2 bucket as sensitive data stores, and verify B2 server-side
encryption, object versioning/lifecycle policy, and least-privilege storage
credentials outside this repository.

The in-cluster Traefik→Vector OTLP/HTTP hop, Vector→Quickwit HTTP hop, and
Grafana→Quickwit HTTP hop are plaintext. NetworkPolicies restrict destinations
but provide neither confidentiality nor authentication against a compromised
pod or host; this is an explicitly accepted risk for the isolated home-lab
cluster. If the threat model changes, add TLS/mTLS (for example with
cert-manager) for the OTLP exporter/listener and Quickwit endpoints, or route
through an authenticated proxy/mesh.

## Validation and rollout

Traefik and Quickwit are independent Applications without cross-Application
sync-wave ordering. PostSync bootstrap hooks run after the sync phase waves, so
Traefik can start before the access-log index exists; the access-log sink
retries HTTP 404 while an index is being created and its disk buffer holds
records during the gap. The bootstrap Jobs are Helm hooks with
`hook-succeeded` deletion; they normally disappear after a successful sync.
Verify the persisted `quickwit-bootstrap` ConfigMap and use
`quickwit index describe`/the index API rather than expecting the Jobs to
remain.

1. Confirm the `quickwit-bootstrap` ConfigMap contains both mappings (or query
   the Quickwit index API with `quickwit index describe`) and that the access
   index mapping matches the nested schema.
2. Because `accessLog.enabled` and the OTLP flags are explicit, verify the
   Traefik Deployment args include `--experimental.otlpLogs=true`,
   `--accesslog.otlp=true`, and `--accesslog.otlp.http=true`.
3. Request an internal route and verify within the 10-second commit window:
   - a document exists in `traefik-access_logs-v0_1`;
   - its nested fields match the schema documentation;
   - no access-log document appeared in `vector-kubernetes_logs-v0_2`;
   - `url.query` keeps ordinary parameters and masks `token`/signature values;
   - `user_agent.original` is present when the client sent User-Agent.
4. Check the Prometheus targets and the Vector/Quickwit alerts after traffic.

Run the contract checks locally with the pinned tools, PyYAML, and the Helm
repositories registered from `astrarium.toml`'s `[catalog].helm_repositories`
(see `hack/ci/README.md`):

```bash
mise install --locked
helm repo add quickwit https://helm.quickwit.io --force-update
helm repo add vector https://helm.vector.dev --force-update
helm repo update
mise run validate:vector
python3 hack/ci/validate-dashboards.py
```
