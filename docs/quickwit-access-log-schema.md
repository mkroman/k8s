# Quickwit access-log schema

`traefik-access_logs-v0_1` is declared in
[`quickwit/values.yaml`](../quickwit/values.yaml) and created by the chart's
bootstrap Job. It stores 30 days of access logs, with hourly retention
evaluation and a 10-second index commit timeout so recent requests become
searchable promptly. The short commit timeout trades query freshness for more
small splits and merge/write amplification; monitor Quickwit split/merge
health and raise it in a new index version if sustained traffic makes that
overhead material.

The mapping uses nested `object` fields whose leaf paths mirror
OpenTelemetry semantic-convention names. The nested layout is a Quickwit
storage choice, not an OTel requirement: OTel attributes are dotted keys, and
real nested objects produce the same paths (`http.request.method`, `url.path`,
etc.) without literal dots in field names.

## Why a dedicated index

The existing `vector-kubernetes_logs-v0_2` index stores arbitrary container
output in a general schema. Access logs need different types, cardinalities,
queries, and retention behavior:

- Router, service, status, method, and latency need typed and fast leaves for
  filtering and aggregations.
- User-Agent and query strings are high-cardinality text and must not be fast
  fields.
- Access logs contain request-level personal data and must have an explicit
  retention policy.
- Mixing per-request access records into the container-log index would make
  both datasets harder to query and retain.

Quickwit's auto-created `otel-logs-v0_9` index is also unsuitable: it is a
generic OTLP envelope (`body` and `attributes` JSON), its default search field
targets `body.message`, and it has no retention block. This index is **not**
declared or managed by the repository. The older `otel-logs-v0_7` index from
Quickwit 0.8 remains in B2 for its existing data.

## Mapping decisions

### Object mappings, not opaque JSON

Every known access-log field uses a typed leaf inside a nested `object`.
Quickwit supports nested objects as long as they do **not** contain arrays of
objects. Every value Vector emits is scalar (including one User-Agent string
and one query string), so the nested layout does not discard data.

Using a single `type: json` field would preserve arbitrary bytes but lose
per-leaf types, fast fields, and tokenizer control. The existing `kubernetes`
field in the container-log index uses `json` because pod labels and
annotations are open-ended; the access-log schema is fixed and benefits from
typed object mappings. A JSON parent with separately declared dotted leaves is
also avoided because Quickwit's handling of fast subfields under JSON parents
has known limitations.

Optional fields are omitted rather than stored as null or empty objects.
The access index uses `doc_mapping.mode: strict`: an unknown field is counted
as `doc_mapper_error` (or `json_parse_error`/`otlp_parse_error` for payload
failures) instead of being silently ignored, so Vector/Quickwit schema drift
is visible to the `QuickwitAccessLogIndexErrors` alert, which matches every
non-`valid` `docs_processed_status`. The Vector contract test checks that every
field emitted by the normalizer exists as a mapping leaf with the expected
scalar type, non-null value, and raw-token byte limit. A schema change should
create a new versioned index (for example `...-v0_2`) and a migration plan;
index configuration, including mapping, retention, and indexing settings, is
immutable after creation, and the bootstrap Job uses describe-or-create and
does not mutate an existing index.

### OpenTelemetry alignment

Field names and meanings follow OTel semantic conventions where a convention
exists. The table lists the Quickwit path, type, source, and notes.

| Quickwit path | Type / indexing | Source | Notes |
| --- | --- | --- | --- |
| `timestamp` | `datetime`, fast, ms precision | OTLP record time (`StartUTC`) | `rfc3339`/`unix_timestamp` input; `rfc3339` output |
| `service.name` | `text`, raw, fast | OTel Resource `service.name` | `traefik-access` |
| `k8s.namespace.name` | `text`, raw, fast | OTel Resource `k8s.namespace.name` | Traefik pod namespace |
| `k8s.pod.name` | `text`, raw, fast | OTel Resource `k8s.pod.name` | Replica debugging |
| `http.request.method` | `text`, raw, fast | `RequestMethod` | Known OTel method or `_OTHER` |
| `http.request.method_original` | `text`, raw | `RequestMethod` | Present only when different from the normalized method |
| `http.request.body.size` | `u64`, fast | `RequestContentSize` | Bytes |
| `http.response.status_code` | `u64`, fast | `DownstreamStatus` | Status returned to the client; Traefik's hijacked WebSocket `0` maps to `101` Switching Protocols; non-numeric or other values outside 100–999 abort |
| `http.response.body.size` | `u64`, fast | `DownstreamContentSize` | Bytes |
| `http.server.request.duration` | `f64`, fast | `Duration` | Seconds; see below |
| `server.address` | `text`, raw, fast | `RequestHost` | Lowercased host; IPv6 brackets stripped; ≤60 chars |
| `server.port` | `u64`, fast | `RequestPort` | Valid 1–65535, otherwise `80`/`443` fallback; omitted when unknown scheme has no valid port |
| `client.address` | `ip` | TCP peer from `ClientAddr` | IPv4 or IPv6 without port |
| `url.path` | `text`, default | Path part of `RequestPath` | Default search field |
| `url.query` | `text`, default | Query part of `RequestPath` | Without `?`; credential values redacted |
| `url.scheme` | `text`, raw | `RequestScheme` | Lowercased scheme (typically `http` or `https`) |
| `user_agent.original` | `text`, default | `User-Agent` header | Full string; not parsed into derived fields |
| `network.protocol.version` | `text`, raw | `RequestProtocol` | `1.0`, `1.1`, `2`, `3` |
| `tls.protocol.version` | `text`, raw | `TLSVersion` | Absent for plain HTTP |
| `traefik.entrypoint` | `text`, raw, fast | `entryPointName` | Vendor-specific; kept up to 240 UTF-8 bytes, otherwise 60-character truncated |
| `traefik.router` | `text`, raw, fast | `RouterName` | Vendor-specific; primary grouping field; kept up to 240 UTF-8 bytes, otherwise 60-character truncated |
| `traefik.service` | `text`, raw, fast | `ServiceName` | Vendor-specific backend service; kept up to 240 UTF-8 bytes, otherwise 60-character truncated |
| `traefik.origin_status_code` | `u64`, fast | `OriginStatus` | Vendor-specific; omitted for `0` or values outside 100–999 |
| `traefik.retry_attempts` | `u64`, fast | `RetryAttempts` | Vendor-specific; defaults to 0 and clamps negative values |
| `trace_id` | `text`, raw | Traefik `trace_id` attribute | Promoted from the OTLP log attribute (native record trace ID also accepted as fallback), when tracing is enabled |
| `span_id` | `text`, raw | Traefik `span_id` attribute | Promoted from the OTLP log attribute (native record span ID also accepted as fallback), when tracing is enabled |

#### Conformance notes

- `http.request.method`, `http.response.status_code`, `url.path`, `url.query`,
  `url.scheme`, `server.address`, `server.port`, `client.address`,
  `network.protocol.version`, and `user_agent.original` align with stable OTel
  semantic conventions. `user_agent.original` is the standard representation
  of the User-Agent header; it is not stored again as an
  `http.request.header.user-agent` field.
- `http.request.body.size`, `http.response.body.size`, and
  `tls.protocol.version` are currently development-stability OTel attributes
  but use the standard names and types.
- `http.server.request.duration` is a stable OTel **metric** name and unit
  (seconds), not a formally registered log attribute. It is used as a log
  field by convention in OTel-native tooling (for example Collector Azure log
  translation and OTel HTTP logging guides), so it is preferred over a custom
  `duration_ms`. The stored value is seconds and is displayed/queryable in
  seconds; there is no conversion in the dashboards. There is no official
  registered OTel log attribute for per-request duration.
- `service.name`, `k8s.namespace.name`, and `k8s.pod.name` are OTel
  **Resource** attributes. Keeping them as top-level fields is a deliberate
  denormalization for log query ergonomics; their names and values still match
  OTel resource semantics.
- `traefik.*` fields are explicit vendor extensions. Vendor fields stay under
  the `traefik.*` namespace. `http.request.method_original` is the standard
  OTel attribute emitted only when the normalized method differs from the
  original. No custom `duration_ms` field is stored.
- The OTLP formatted body is discarded. It duplicates the attributes and is
  not part of the schema.

### User-Agent and query strings

- `user_agent.original` stores the full header string in a tokenized `text`
  field. It is not a fast field: User-Agent has high cardinality and is not a
  grouping dimension in this schema. Parsing User-Agent into name/version/OS
  objects is intentionally deferred; it would add a high-maintenance derived
  schema and is not needed for initial retention and search.
- `url.query` stores the query string without the leading `?`. Known
  credential/signature parameter **values** are replaced with `REDACTED` by
  Vector while keys and other values remain. This follows OTel URL guidance
  for sensitive query parameters while still making the query useful for
  debugging. Query strings can contain sensitive data; do not expose this
  index publicly or extend retention without reviewing that.
- Path and query are split at the first `?`. `url.path` is the default search
  field; query-specific searches use `url.query`.

### Fast fields and tokenizers

Fast fields are limited to dimensions used for filtering, grouping, sorting,
or aggregations: timestamp, `service.name`, namespace/pod,
router/service/entrypoint, method, status codes, body sizes, duration, server
address/port, and retry attempts.
`url.path`, `url.query`, and `user_agent.original` use the default tokenizer
without fast indexing because they are high-cardinality text.

`client.address` is an `ip` field (not fast) parsed from `ClientAddr`, the
actual TCP peer. Traefik is the edge proxy here, so this is the client address
rather than `ClientHost`, which can be influenced by `X-Forwarded-For`. If a
trusted upstream proxy is introduced later, configure Traefik forwarded
headers and revisit whether to add a separate `network.peer.address`.

Quickwit's `raw` tokenizer drops tokens **255 UTF-8 bytes or longer**
(`RemoveLongFilter::limit(255)` uses `<`). Raw-mapped fields are therefore
capped at 60 characters in Vector, which is at most 240 UTF-8 bytes plus the
11-byte `[TRUNCATED]` suffix (251 bytes worst case). `traefik.entrypoint`,
`traefik.router`, and `traefik.service` are ASCII Kubernetes DNS names that
can legitimately exceed 60 characters; they are kept intact up to 240 UTF-8
bytes and fall back to the 60-character cut beyond that. The contract test
asserts the byte bound on every emitted raw leaf.

## Queries

Quickwit addresses nested leaves with dots. The text fields use the default
tokenizer with the default `record: basic`, so phrase queries (double-quoted
multi-token strings) are not supported. Use term, IP, and range filters:

```text
http.response.status_code:>=500
http.response.status_code:>=500 AND traefik.router:grafana@kubernetescrd
traefik.router:whoami@kubernetescrd AND url.path:api
url.query:from
url.query:REDACTED
user_agent.original:Mozilla
client.address:203.0.113.10
http.server.request.duration:>1.0
```

Aggregations operate on fast leaves, not on parent objects:

```json
{
  "query": "*",
  "max_hits": 0,
  "aggs": {
    "by_router": {
      "terms": {"field": "traefik.router"},
      "aggs": {
        "errors": {
          "terms": {"field": "http.response.status_code"}
        }
      }
    }
  }
}
```

The Grafana Quickwit datasource flattens `_source` for log display, so
`logMessageField: url.path` works and nested leaves appear as their dotted
paths in the log details.

## Retention and ownership

- Retention: 30 days, hourly schedule. Increasing retention extends object
  storage on B2/S3 and should be an explicit capacity decision.
- Timestamp used for split time ranges and retention is the Traefik request
  start time (`timestamp`), not the Vector ingestion time.
- Quickwit index configuration—including the mapping, retention period, and
  indexing settings such as `commit_timeout_secs`—is fixed when the index is
  created. Editing `quickwit/values.yaml` does not update an existing
  `traefik-access_logs-v0_1`; the bootstrap job uses `index describe || index
  create` and leaves existing indexes untouched. Changing any of those
  settings requires a new versioned index, backfill/reindex, and cutover.
- The index files live under the configured S3/B2 root; the indexer and
  searcher persistent volumes are working storage, not the durable copy.
  Verify B2/S3 encryption, versioning/lifecycle, and least-privilege access
  outside this repository, and protect/encrypt Vector's persistent volume.
