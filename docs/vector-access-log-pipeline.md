# Vector access-log pipeline

The aggregator configuration lives in
[`vector/values-aggregator.yaml`](../vector/values-aggregator.yaml). It adds a
dedicated Traefik OTLP source, a VRL normalizer, a Quickwit sink, and pipeline
health alerts without changing the agent or the existing Kubernetes-log and
generic OTLP sinks.

## Routing and source isolation

Traefik sends access logs to a **dedicated OTLP/HTTP source on port 4328**:

```yaml
sources:
  traefik_otel:
    type: opentelemetry
    grpc:
      address: 0.0.0.0:4327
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

Missing or null required fields abort and drop the record. Optional fields are
omitted when absent, null, or empty. `RequestHost`, `RouterName`,
`ServiceName`, `entryPointName`, `ClientAddr`, `OriginStatus`, `RequestPort`,
`TLSVersion`, trace/span IDs, User-Agent, and Kubernetes metadata are all
optional during normalization. In particular, unmatched routes (404s),
middleware short-circuits, and hostless HTTP/1.0 requests normalize rather
than disappearing.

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
no dashboard conversion; values are stored and displayed in seconds.

### Server address and port

`RequestHost` maps to lowercased `server.address`; it is omitted when absent
or `-`. Traefik reports `RequestPort: "-"` when the Host header omits an
explicit port. In that case the normalizer falls back to `443` for
`https` and `80` for `http`, so `server.port` is useful for typical requests.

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
stored when it is in the HTTP range 100–599; `0` and invalid values omit
`traefik.origin_status_code`.

### Query redaction

`RequestPath` is split at the first `?` into `url.path` and `url.query`. If a
query is present, Vector splits it on `&` and `;`, splits each segment at the
first `=`, and normalizes the parameter key before matching the deny-list:

- percent-decoding (`%74oken` → `token`)
- `+` to space and whitespace stripping
- lowercasing (handles `Token`, `ACCESS_TOKEN`, `X-Amz-Signature`, etc.)
- stripping bracket suffixes (`token[]`, `token[0]`)

Sensitive values are replaced with `REDACTED` while the raw key spelling,
parameter order, and other values are preserved; separators are normalized to
`&`. The deny-list includes OTel's default signature keys
(`X-Amz-Signature`, `X-Amz-Credential`, `X-Amz-Security-Token`,
`AWSAccessKeyId`, `Signature`, `sig`, `X-Goog-Signature`) plus common
credential names: `access_token`, `id_token`, `refresh_token`,
`client_secret`, `token`, `password`, `passwd`, `secret`, `secret_key`,
`api_key`, `api-key`, `apikey`, `key`, `session`, `session_id`, `sessionid`,
`jwt`, `authorization`, `private_key`, `code`, and `auth`.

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
and storage amplification: path 4096 characters, query 8192 (after redaction),
User-Agent 1024, server address/router/service/entrypoint 512, original method
64, trace/span IDs 64, TLS version 32. Truncation uses a `[TRUNCATED]` suffix
where space allows. The sink also caps batches at 8 MiB and 1000 events.

## VRL implementation choices

The VRL uses built-in functions and direct scalar reads:

- `split(value, "?", limit: 2)` separates path and query; `split` on `/` splits
  the protocol version.
- `starts_with`, `split`, `is_ipv4`, and `is_ipv6` validate/extract the peer
  address without a regex IP parser.
- Query redaction uses `split`, `map_values` with a closure, `decode_percent`,
  `strip_whitespace`, `downcase`, `replace`, `includes`, and `join!`.
- `truncate` bounds free-form strings; `to_int`/`to_float` convert numeric
  fields after explicit null checks.
- Optional attributes are only read after null checks; no whole
  `.attributes` map is copied into a local variable.
- Regex use is limited to stripping `.0` from HTTP/2/3 versions and removing
  bracket suffixes from query keys.
- `. = out` replaces the event once; the original OTLP envelope is never
  emitted.

The program is exercised against fixtures in
[`hack/ci/test-vector-config.py`](../hack/ci/test-vector-config.py), including
missing routing/host fields, `OriginStatus: 0`, `RequestPort: "-"`, bracketed
IPv6, lowercase/unknown methods, missing optional fields, and adversarial
query redaction. Every normalized output leaf is checked against the Quickwit
mapping. Native Vector `[[tests]]` also run through the rendered aggregator
topology to verify a canonical event normalizes, and that both a missing
required attribute (`drop_on_abort`) and a runtime conversion error
(`drop_on_error`) produce no default output.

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
      max_bytes: 8388608 # 8 MiB
    retry_strategy:
      type: custom
      status_codes: [404, 408, 429, 500, 501, 502, 503, 504, 505]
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
- **404 is retried** along with 408, 429, and 5xx, so a rollout before the
  Quickwit index exists does not discard records. A 400-class schema error is
  not retried forever.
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
| `VectorTargetDown` | `up` is 0 or absent for `vector-agent`/`vector-aggregator` |
| `VectorComponentErrors` | Component errors persist for 10 minutes |
| `VectorEventsDiscarded` | Non-intentional discards increase for 5 minutes |
| `TraefikAccessLogNormalizationDiscarded` | The normalizer aborts/discards events (`intentional="true"`) |
| `VectorBufferNearFull` | A disk buffer exceeds 80% for 10 minutes |
| `VectorBufferCritical` | A disk buffer exceeds 95% for 5 minutes |
| `TraefikAccessLogPipelineStalled` | Traefik traffic > 0 while the access sink's send rate is 0/absent for 10 minutes |
| `QuickwitAccessLogIndexErrors` | Non-valid processed-doc status increases over 5 minutes, held for 5 minutes |
| `QuickwitAccessLogIndexStalled` | Vector sends access logs while Quickwit's valid processed rate is 0/absent for 10 minutes |
| `QuickwitDown` | Quickwit target is 0 or absent for 5 minutes |

Stalled and target-down expressions default missing metric series to zero with
`or on() vector(0)` / `absent()`, so they also fire when the metric is missing
rather than only when it is present with value zero. Component-level alerts
require errors to persist before firing, while the normalization-discard and
non-intentional discard alerts cover event loss directly. See
[Grafana monitoring](grafana-monitoring.md) for dashboards and thresholds.
