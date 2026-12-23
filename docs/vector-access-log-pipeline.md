# Vector access-log pipeline

The aggregator configuration lives in
[`vector/values-aggregator.yaml`](../vector/values-aggregator.yaml). It adds a
dedicated Traefik OTLP source, a VRL normalizer, a Quickwit sink, and pipeline
health alerts. The same release also updates agent operational settings
(metric expiry, Kubernetes log discovery cooldown, and flat OTLP sink syntax)
and the existing OTLP paths (native log decoding, restored acknowledgements,
and 3 GiB generic OTLP buffers); Kubernetes container logs and generic OTLP
logs/traces keep their existing index endpoints.

## Routing and source isolation

Traefik sends access logs to a **dedicated OTLP/HTTP source on port 4328**:

```yaml
sources:
  traefik_otel:
    type: opentelemetry
    # Vector requires both protocol blocks; Traefik only uses HTTP 4328, so
    # the unused gRPC listener stays on pod loopback.
    grpc:
      address: 127.0.0.1:4327
    http:
      address: 0.0.0.0:4328
```

The source intentionally has **no `decoding` block**. In Vector 0.60+, setting
`decoding.codec: otlp` preserves the raw OTLP envelope (`resourceLogs`), which
hides `.resources` and `.attributes` from VRL. Omitting `decoding` uses native
log conversion, producing typed `.attributes`, `.resources`, `.message`, and
record trace fields. The normalizer reads typed attributes, not the formatted
JSON body.

The generic application source (`otel` on 4317/4318) keeps OTLP preservation
only for traces:

```yaml
sources:
  otel:
    type: opentelemetry
    decoding:
      codec: otlp
      signal_types: [traces]
```

Generic OTLP logs are therefore converted natively and continue directly to
`quickwit_otel_logs`, where the OTLP sink converts them back to OTLP for
Quickwit. Traces retain OTLP shape for the trace sink.

The aggregator Service exposes port 4328, but the NetworkPolicy admits it only
from Traefik pods in the `traefik` namespace. Other pods cannot forge
`traefik-access` records through the dedicated listener, and a full access-log
buffer backpressures the dedicated source rather than the generic
`otel.logs` path. `service.name` from Traefik still becomes `service.name` in
the document and is required by the normalizer.

## Normalization contract

`normalize_traefik_access` produces exactly the nested document described in
[Quickwit access-log schema](quickwit-access-log-schema.md). It has
`drop_on_error: true` and `drop_on_abort: true`, so a malformed event is
discarded and counted rather than forwarded as raw OTLP to the JSON sink.
Errors increment the component error and `intentional="false"` discard
metrics; explicit VRL `abort`s increment the normalizer's
`intentional="true"` discard metric, which is alerted separately.

### Required fields and null handling

VRL's `to_int(null)`, `to_float(null)`, and `to_string(null)` coerce null to
zero/empty rather than failing. The normalizer explicitly checks required
HTTP/OTLP fields for null before conversion:

- `RequestMethod`, `RequestPath`, `RequestProtocol`, `RequestScheme`
- `DownstreamStatus`, `RequestContentSize`, `DownstreamContentSize`, `Duration`
- resource `service.name`

Missing or null required fields abort and drop the record. Required numeric
values are validated before mapping to Quickwit's unsigned fields:
`DownstreamStatus` and `Duration` must parse as numbers (a non-numeric value
aborts rather than falling back to a default), body sizes must be
non-negative, and `DownstreamStatus` must be `100–999`. The accept range goes
to 999 because Go's `ResponseWriter` and both Traefik proxies forward
non-standard backend statuses up to 999, so those are indexed as sent.
Hijacked WebSocket upgrades are the one mapping exception: Traefik's capture
middleware never sees a `WriteHeader` before `Hijack()`, so Traefik reports
`DownstreamStatus: 0` (its entrypoint metrics likewise report
`protocol="websocket", code="0"`). The normalizer maps that `0` to `101`
Switching Protocols so WebSocket requests are indexed with their connection
duration instead of aborting and dropping every WebSocket access record. Other
out-of-range status values still abort and are visible through the discard
alert. A negative `Duration` (Traefik subtracts wall-clock UTC timestamps, so
a backward clock step during a request yields a small negative value) is
clamped to `0` instead of dropping the record. Optional fields are omitted
when absent, null, or empty.
`RequestHost`, `RouterName`, `ServiceName`, `entryPointName`, `ClientAddr`,
`OriginStatus`, `RequestPort`, `TLSVersion`, trace/span IDs, User-Agent, and
Kubernetes metadata are all optional during normalization. In particular,
unmatched routes (404s), middleware short-circuits, and hostless HTTP/1.0
requests normalize rather than disappearing.

### OTel method semantics

OTel HTTP method names are case-sensitive. The normalizer compares the raw
method against the exact known list (`CONNECT`, `DELETE`, `GET`, `HEAD`,
`OPTIONS`, `PATCH`, `POST`, `PUT`, `QUERY`, `TRACE`) and uses `_OTHER` for
unknown or non-canonical spellings. `http.request.method_original` is written
only when the raw value differs from `http.request.method`; for example `get`
becomes `_OTHER` with original `get`.

### Protocol version

Traefik reports `HTTP/1.1`, `HTTP/2.0`, etc. OTel's
`network.protocol.version` examples use `1.0`, `1.1`, `2`, `3`. The normalizer
splits on `/` and maps `2.0`/`3.0` to `2`/`3`.

### Duration

Traefik's `Duration` attribute is nanoseconds. The normalizer writes
`http.server.request.duration` as a floating-point number of **seconds** by
dividing by `1_000_000_000`. This matches the stable OTel HTTP metric name and
unit reused as a log attribute convention. There is no `duration_ms` field and
no dashboard conversion; values are stored and displayed in seconds. Traefik
computes the duration from wall-clock timestamps, so a backward clock step
during a request can produce a small negative value; the normalizer clamps it
to `0.0` instead of aborting.

### Server address and port

`RequestHost` maps to lowercased `server.address`; it is omitted when absent
or `-`, and surrounding IPv6 brackets are removed so `[2001:db8::1]` and
`[2001:db8::1]:443` both become `2001:db8::1`. Traefik reports
`RequestPort: "-"` when the Host header omits an explicit port. Valid ports
are `1–65535`; missing or invalid values fall back to `443` for `https` and
`80` for `http`. For unknown schemes with no valid port, `server.port` is
omitted (never emitted as null); `server.address` is still emitted if present.

### Client address

Traefik's `ClientAddr` is `IP:port`, including bracketed IPv6
(`[2001:db8::1]:443`). The normalizer uses VRL's `starts_with`, `split`,
`is_ipv4`, and `is_ipv6` functions to extract and validate the peer address.
It does not use `ClientHost`/`X-Forwarded-For`, which is not trusted at the
edge. Missing, null, or invalid addresses omit `client.address`; they do not
fail the record.

### Origin status

Traefik initializes `OriginStatus` to `0` when Traefik itself responds
(unmatched route, redirect, middleware error). A valid origin status is only
stored when it is in the range 100–999; `0` and invalid values omit
`traefik.origin_status_code`. `RetryAttempts` defaults to `0` and negative
values are clamped to `0`.

### Query redaction

`RequestPath` is split at the first `?` into `url.path` and `url.query`. If a
query is present, Vector splits it on `&` and `;`, splits each segment at the
first `=`, and normalizes the parameter key before matching the deny-list:

- percent-decoding (`%74oken` → `token`)
- `+` to space and whitespace removal
- lowercasing (handles `Token`, `ACCESS_TOKEN`, `X-Amz-Signature`, etc.)
- stripping bracket/array and numeric suffixes (`token[]`, `token[0]`,
  `token.0`)
- removing `-`, `_`, and `.` separators for matching, so `access_token`,
  `access-token`, and `accessToken` all compare as `accesstoken`; leading
  `x-` variants such as `x-api-key` and `x-auth-token` are listed explicitly

Sensitive values are replaced with `REDACTED` while the raw key spelling,
parameter order, and other values are preserved; separators are normalized to
`&`. The deny-list includes OTel's default signature keys
(`X-Amz-Signature`, `X-Amz-Credential`, `X-Amz-Security-Token`,
`AWSAccessKeyId`, `Signature`, `sig`, `X-Goog-Signature`) plus common
credential names: `access_token`, `id_token`, `refresh_token`,
`client_secret`, `token`, `password`, `passwd`, `secret`, `secret_key`,
`api_key`, `api-key`, `apikey`, `key`, `session`, `session_id`, `sessionid`,
`jwt`, `authorization`, `private_key`, `code`, `auth`, plus `auth_token`,
`oauth_token`, `oauth2_token`, `x-auth-token`, `x-api-token`, `x-api-key`,
`session_token`, and `security_token`.

If no query is present, `url.query` is omitted. This is a deny-list, not a
data-loss-prevention proof: an unusual proprietary secret parameter name can
still be logged. Add names to `sensitive_keys` and its adversarial fixture
when a backend introduces one. Duplicate parameters are all redacted, and
semicolon separators are supported.

### User-Agent

The Traefik allowlist keeps only the `User-Agent` request header. Vector maps
it to `user_agent.original` and truncates values over 1024 characters with a
`[TRUNCATED]` suffix. It does not call `parse_user_agent`; logging the full
string is the requirement, and keeping derived name/version/OS fields out of
the schema avoids maintaining a parser-derived model. Empty or missing headers
omit the object.

### Resource attributes

`service.name`, `k8s.namespace.name`, and `k8s.pod.name` are copied from OTLP
resources. `k8s.*` is emitted only when present and non-empty; missing
Kubernetes detection does not drop the record. `service.name` is required and
is stored as the top-level `service.name` field.

### Length limits

Untrusted free-form fields are bounded before indexing to limit log-volume
and storage amplification. `truncate` limits the content length before
appending the 11-byte `[TRUNCATED]` suffix:

- default-tokenized text: path 4096 characters, query 8192 after redaction,
  User-Agent 1024;
- raw/indexed text: `server.address`, `service.name`, Kubernetes
  namespace/pod, `url.scheme`, `network.protocol.version`,
  `http.request.method_original`, and trace/span IDs are capped at 60
  characters. Sixty UTF-8 characters are at most 240 bytes, so even after the
  suffix the value is at most 251 bytes—below Quickwit's 255-byte
  raw-tokenizer drop limit (which discards tokens 255 bytes or longer);
- `traefik.entrypoint`/`router`/`service` are Kubernetes DNS names (plus an
  `@provider` suffix), so the 60-character rule would cut valid production
  names (for example `websecure-rwx-openwebui-...@ku[TRUNCATED]`) and make
  routers collide in dashboards. Values of at most 240 UTF-8 bytes are kept
  intact; longer values fall back to the same 60-character cut, so the
  raw-tokenizer bound still holds;
- TLS version is capped at 32 characters.

The access-log sink caps batches at 4 MiB and 1000 events. Quickwit's
`ingest_api.content_length_limit` is raised to 16 MiB so serialization/framing
overhead cannot turn a capped batch into a non-retryable `413 Payload Too
Large`. The Kubernetes container-log HTTP sink uses the same 4 MiB / 1000-event
batch cap for the same reason; without it, Vector's default pre-serialization
batch estimate could exceed Quickwit's default 10 MiB body limit and drop whole
batches.

## VRL implementation choices

The VRL uses built-in functions and direct scalar reads:

- `split(value, "?", limit: 2)` separates path and query; `split` on `/` splits
  the protocol version.
- `starts_with`, `split`, `is_ipv4`, and `is_ipv6` validate/extract the peer
  address without a regex IP parser.
- Query redaction uses `split`, `map_values` with a closure, `decode_percent`,
  `downcase`, `replace`, `includes`, and `join`.
- `truncate` bounds free-form strings; `to_int`/`to_float` convert numeric
  fields after explicit null checks and range validation.
- Optional attributes are only read after null checks; no whole
  `.attributes` map is copied into a local variable.
- Regex use is limited to stripping `.0` from HTTP/2/3 versions, stripping
  IPv6 brackets from `RequestHost`, and canonicalizing query keys (stripping
  bracket/numeric suffixes and `-`, `_`, `.`, and whitespace).
- `. = out` replaces the event once; the original OTLP envelope is never
  emitted.

The program is exercised against fixtures in
[`hack/ci/test-vector-config.py`](../hack/ci/test-vector-config.py), including
missing routing/host fields, `OriginStatus: 0`, `RequestPort: "-"` and invalid
ports, bracketed IPv6 hosts/peers, unknown schemes, long/unicode raw fields,
lowercase/unknown methods, missing optional fields, and adversarial query
redaction variants. Every emitted leaf is checked against the Quickwit
mapping for path, non-null value, scalar type, and raw-token byte limit.
Native Vector `[[tests]]` also run through the rendered aggregator topology to
verify a canonical event normalizes, and that missing required fields, runtime
conversion errors, out-of-range statuses, and negative sizes produce no
default output (`drop_on_abort`/`drop_on_error`). A live test starts Vector
with the rendered OTLP source/normalizer, posts an OTLP protobuf log payload
to the HTTP listener, and verifies the decoded and normalized output.

## Quickwit sink and buffering

```yaml
sinks:
  quickwit_traefik_access_logs:
    type: http
    method: post
    inputs: [normalize_traefik_access]
    encoding:
      codec: json
    framing:
      method: newline_delimited
    uri: "http://quickwit-indexer.quickwit-prod.svc.cluster.local:7280/api/v1/traefik-access_logs-v0_1/ingest"
    batch:
      max_events: 1000
      timeout_secs: 1
      max_bytes: 4194304 # 4 MiB
    retry_strategy:
      type: custom
      # 404, 408, 429, and every 500–599 response are listed in values.
    acknowledgements:
      enabled: true
    buffer:
      type: disk
      max_size: 2147483648 # 2 GiB
      when_full: block
```

Design decisions:

- **Dedicated source + sink + disk buffer** isolates access-log processing and
  backpressure from the generic OTLP log path and Kubernetes container logs.
  The generic OTLP logs do not share a blocking route transform with access
  logs.
- **Retries stay unlimited** (Vector's default). An explicit
  `request.retry_attempts: 10` would exhaust after roughly two minutes and
  discard batches during a Quickwit outage, defeating the disk buffer.
- **404 is retried** along with 408, 429, and every 500–599 response, so a
  rollout before the Quickwit index exists or a transient server/storage
  failure does not discard records. A 400-class schema error is not retried
  forever.
- **Acknowledgements with a disk buffer** mean Vector keeps events until they
  are either durably persisted in the sink's disk buffer or accepted by
  Quickwit. The OTLP source may be acknowledged once the event is in the disk
  buffer, before Quickwit ingests the batch; the buffered event is retried
  until delivered.
- **`when_full: block`** prioritizes durability over dropping newest events.
- **Aggregator PVC stays 20 GiB.** Changing `volumeClaimTemplates` on an
  existing StatefulSet is immutable, so the template was not increased. The
  configured buffers are 8 GiB (Kubernetes logs) + 3 GiB (other OTLP logs) +
  3 GiB (OTLP traces) + 2 GiB (access logs) = 16 GiB, leaving 4 GiB of headroom
  for Vector's data directory, filesystem overhead, and buffer files.
- The access-log sink uses Quickwit's JSON ingest endpoint for
  `traefik-access_logs-v0_1`, not the generic OTLP endpoint.

## Pipeline health and alerts

[`vector/templates/prometheusrule.yaml`](../vector/templates/prometheusrule.yaml)
renders the rules from `vector.prometheusRule.rules`. The rules are enabled
only in the aggregator values so the agent and aggregator releases do not
create duplicate `PrometheusRule` objects. The `vector-aggregator` AppProject
allows `monitoring.coreos.com/PrometheusRule`.

| Alert | Signal |
| --- | --- |
| `VectorTargetDown` | `up` is 0 or absent for `vector-agent`/`vector-aggregator` for 5 minutes |
| `VectorComponentErrors` | Component errors recur continuously for 10 minutes (5-minute lookback; one-off errors excluded) |
| `VectorEventsDiscarded` | Non-intentional discards increase in 5 minutes, held 1 minute |
| `TraefikAccessLogNormalizationDiscarded` | The normalizer aborts/discards events (`intentional="true"`) in 5 minutes, held 1 minute |
| `TraefikAccessLogIngressRejected` | Vector rejects Traefik OTLP log requests (`traefik_otel` `request_failed` component errors, for example an undecodable protobuf batch) in 5 minutes, held 1 minute |
| `VectorBufferNearFull` | A disk buffer exceeds 80% for 10 minutes |
| `VectorBufferCritical` | A disk buffer exceeds 95% for 5 minutes |
| `TraefikAccessLogPipelineStalled` | Traefik traffic > 0 while the access sink's send rate is 0/absent for a 2-minute window, held 8 minutes (~10 minutes total) |
| `QuickwitAccessLogIndexErrors` | Any non-`valid` `docs_processed_status` (`doc_mapper_error`, `json_parse_error`, `otlp_parse_error`, `transform_error`) increases over 5 minutes, held 1 minute |
| `QuickwitAccessLogIndexStalled` | Vector sends access logs while Quickwit's valid processed rate over 2 minutes is 0/absent, held 8 minutes (~10 minutes total; proves parsing/mapping, not split publication/searchability) |
| `QuickwitDown` | Quickwit target is 0 or absent for 5 minutes |

Stalled and target-down expressions default missing metric series to zero with
`or on() vector(0)` / `absent()`, so they also fire when the metric is missing
rather than only when it is present with value zero. One-shot loss alerts use
a 1-minute hold so a single rejected batch or abort can still fire within the
5-minute range window. Because Vector creates labeled error/discard counters
only on the first event, those alerts also match a series that did not exist
five minutes ago (`unless ... offset 5m`); otherwise the newly appearing
counter would have no earlier zero sample for `increase()` to measure and the
first abort or rejected batch would go unnoticed. See
[Grafana monitoring](grafana-monitoring.md) for dashboards and thresholds.
