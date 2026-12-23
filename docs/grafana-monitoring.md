# Grafana monitoring

Grafana provisions observability for the access-log pipeline in three layers:
Prometheus traffic/health metrics, Quickwit log search, and alert rules
evaluated by Prometheus. The dashboards are versioned JSON under
[`grafana/dashboards`](../grafana/dashboards) and rendered by the Grafana chart
sidecar into org 2 in production. Kind disables the dashboard sidecar; its
datasource sidecar still provisions datasources into org 1.

## Datasources

[`grafana/templates/configmap.datasources.yaml`](../grafana/templates/configmap.datasources.yaml)
provisions all datasources pinned to the same org as the Grafana users:

| Datasource | Plugin | Index | Purpose |
| --- | --- | --- | --- |
| `quickwit-prod` | `quickwit-quickwit-datasource` | `vector-kubernetes_logs-v0_2` | Existing container logs |
| `quickwit-traces` | `quickwit-quickwit-datasource` | `otel-traces-v0_*` | Auto-created traces (`v0_7` and `v0_9`) |
| `quickwit-traefik-access` | `quickwit-quickwit-datasource` | `traefik-access_logs-v0_1` | New access-log dataset |

The access-log datasource uses `logMessageField: url.path` because there is no
duplicate `message` field in the schema. The Quickwit plugin flattens
`_source`, so nested fields such as `http.response.status_code`,
`traefik.router`, and `url.query` remain available in the log details and
query editor. Its trace link points at `quickwit-traces`.

## Dashboards

All dashboards follow the repository convention: Prometheus panels use the
dashboard variable `$datasource` (defaulting to the default Prometheus
datasource), and no datasource UID is embedded in dashboard JSON.

Dashboards are grouped into domain folders under `grafana/dashboards/` and
named `<service>-<view>.json`, matching the `Service / View` dashboard title.
The sidecar provider uses the ConfigMap `grafana_folder` annotation and
`foldersFromFilesStructure: true` to provision them into the matching Grafana
folders.

| Folder | Dashboards |
| --- | --- |
| `observability/` | Grafana / Metrics, Prometheus / Stats, Thanos / Overview, Thanos / Store, Quickwit / Indexers, Quickwit / Metastore, Quickwit / Searchers, Logs / Pipeline health |
| `platform/` | Argo CD / Overview, Argo CD / Notifications, cert-manager / Overview, cert-manager / Controller, Longhorn / Overview, Spegel / Overview |
| `networking/` | Traefik / Overview, Traefik / Access logs |
| `data/` | CloudNativePG / Overview, Redis / Overview, NATS / Server, NATS / JetStream |
| `home/` | Home / Climate, Immich / Overview |

Tags combine component names (`argocd`, `cloudnativepg`, `traefik`, `spegel`,
`immich`, etc.) with cross-cutting capability tags `metrics` and `logs`;
implementation or methodology tags such as `red` are not used. The Argo CD,
Longhorn, NATS, Quickwit, Redis, Thanos, Grafana, and Home dashboards were
imported from the live instance and normalized to the portable `$datasource`
convention; the Longhorn dashboard is the upstream example from
grafana.com/17626; Longhorn / Overview has been migrated to `timeseries` panels
with thresholds, PVC-name legends, and `state`-label filters on
`longhorn_volume_state`/`longhorn_volume_robustness` (both export 0/1 series
per `state` label rather than numeric enum values). The legacy
manual `Traefik` and old `Redis / Overview` dashboards were removed in favor of
the managed versions.

### Cluster Overview (`platform/cluster-overview.json`, uid `cluster-overview`)

The Layer-1 entry dashboard answers "what is broken right now?" across the
platform in one view, using only `$datasource` Prometheus panels (no
Grafana-managed Alertmanager/alerts datasource required):

- **Alerts** row: critical/warning firing counts from `ALERTS`, target-down
  alerts (`.*TargetDown`), Alertmanager delivery failures and discovered
  Alertmanager count (prometheus → Alertmanager → ntfy pipeline health), and
  Prometheus rule evaluation failures. A `Firing alerts` table lists firing
  alerts with their identifying labels (`alertname`, `severity`, `context`,
  `exported_service`, `router`, `name`, ...), alongside an `Alerts by state`
  timeline.
- **Platform golden signals** row: Argo CD degraded and OutOfSync app counts
  (`argocd_app_info`), Longhorn degraded/faulted volume counts
  (`longhorn_volume_robustness` filtered by `state`), soonest certificate
  expiry in days (yellow <7d `CertificateExpiringSoon`, red <2d
  `CertificateExpiringCriticallySoon`), PostgreSQL base backup age in hours
  from `barman_cloud_cloudnative_pg_io_last_available_backup_timestamp`
  (yellow 26h `PostgresBackupStale`), Traefik 5xx ratio and P95 latency, plus
  timeseries for ingress rate, 5xx ratio, Thanos query P99 latency, and maximum
  Vector disk-buffer utilization (80% `VectorBufferNearFull`, 95%
  `VectorBufferCritical`).
- **Scrape targets** (collapsed) row lists `up == 0` targets. The
  `stalwart-admin` `/metrics` target is intentionally down while Stalwart's DB
  Prometheus exporter is disabled (`StalwartDown` is intentionally off); any
  other row is a real scrape failure.
- **Annotations:** `Alerts firing` draws red shaded bands from
  `max by (alertname, severity) (ALERTS{alertstate="firing"})` and
  `Argo CD syncs` draws blue bands from successful `argocd_app_sync_total`
  increases, both using a 30s Prometheus annotation step. Dashboard links jump
  to Argo CD, Traefik, CloudNativePG, and Prometheus dashboards with
  `keepTime` and without carrying template variables.

### cert-manager (`platform/cert-manager-overview.json`, `platform/cert-manager-controller.json`)

The two cert-manager dashboards split certificate lifecycle health from
controller runtime health, with links between them:

- **cert-manager / Overview** (`cert-manager-overview`) shows certificate
  readiness, expiry and renewal horizons, expiry/readiness tables, Issuer and
  ClusterIssuer status, and a ClusterIssuers not Ready count (this cert-manager
  version does not export `certmanager_certificate_challenge_status`). The
  `namespace` variable filters certificates by `exported_namespace` because
  cert-manager's own `namespace` metric label is renamed by the scrape target's
  `namespace` label.
- **cert-manager / Controller** (`cert-manager-controller`) shows scrape target
  health, controller sync call/error rates and totals, per-controller sync
  error increase within the selected range, recent cert-manager error logs from
  Quickwit, cainjector controller-runtime reconciles and workqueue depth,
  webhook serving/CA certificate expiry and signing rates, component versions,
  and container CPU and memory usage. The logs panel uses the provisioned
  `quickwit-prod` datasource (`logs_datasource` variable) and shows
  `kubernetes.pod_namespace:cert-manager AND message:error` by default.

### CloudNativePG (`data/cloudnative-pg-overview.json`, uid `cloudnative-pg`)

The CloudNativePG dashboard is provisioned from GitOps and uses `$datasource`.
It exposes the database namespace, CNPG operator namespace, PostgreSQL cluster,
and instances variables. The CNPG metrics' own `cluster` label is renamed to
`cnpg_cluster` at scrape time by `postgres/manifests/podmonitor.yaml` so it does
not collide with the Kubernetes-cluster external label `cluster: rwx` in Thanos.
The dashboard's `cluster` variable derives the PostgreSQL cluster name from the
CNPG pod name (`<cluster>-<n>`) instead of a metric label, which works with
historical Thanos blocks and is independent of the platform `cluster` label.
See [Metric label contract](metric-label-contract.md) for the label scheme.

### Traefik Overview (`networking/traefik-overview.json`, uid `traefik-red`)

The primary traffic dashboard presents request rate, errors, and duration
(the RED method: Rate, Errors, Duration).

- **Headline stats:** total request rate, 5xx ratio (yellow 1%, red 5% matching
  `TraefikHigh5xxRate`), P95 latency (yellow 0.5s, red 1s matching
  `TraefikHighLatencyP95`) across all routers, and 4xx ratio (informational).
  Latency excludes `code="0"` samples: Traefik labels hijacked WebSocket
  upgrades `code="0"` and their duration is the whole connection lifetime, not
  request latency.
- **Requests by router:** `traefik_router_requests_total` grouped by `router`.
- **5xx ratio by router and service:** division of 5xx rate by total rate per
  router/service. A route with no 5xx series renders as 0 instead of “No data”,
  which makes healthy and failing routes comparable.
- **Latency quantiles:** P50/P95/P99 from
  `traefik_router_request_duration_seconds_bucket`, grouped by router/service.
  The histogram buckets were widened from Traefik's four defaults to
  `0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10, 30` seconds so quantiles near the 1s
  alert threshold are meaningful.
- **Status codes and response bytes:** exact status-code distribution and
  response throughput by router.

Router labels are enabled in Traefik (`metrics.prometheus.addRoutersLabels:
true`). Cardinality scales with routers times observed status/method/protocol
label combinations, replicas, and histogram buckets; it is manageable in this
small cluster and gives alerts per route rather than only aggregate
entrypoint/service metrics. Monitor series count if route diversity grows.

### Logs / Pipeline health (`observability/logs-pipeline-health.json`, uid `vector-log-pipeline`)

This dashboard combines Vector and Quickwit metrics to show whether access
logs are flowing end to end:

- Vector targets up and Quickwit targets up.
- OTLP requests rejected by the `traefik_otel` source over the last hour (red
  at 1 or more), matching `TraefikAccessLogIngressRejected`.
- Traefik request rate, access-log send rate, and the two plotted together.
- Vector component errors, sent events by component, and intentional versus
  unintentional discarded events.
- Disk-buffer utilization per `job`/`buffer_id`/`stage` (size divided by
  configured maximum).
- Quickwit `quickwit_indexing_processed_docs_total` for
  `index="traefik-access_logs-v0_1"` split by `docs_processed_status`
  (`valid`, `doc_mapper_error`, `json_parse_error`, `otlp_parse_error`,
  `transform_error`). The metric counts parsed/mapped documents; publication
  and searchability are verified by reading the index.

A healthy state has the Traefik request and access-log send lines tracking
each other, valid docs increasing, no errors, and buffers near zero outside a
Quickwit outage.

### Traefik access logs (`networking/traefik-access-logs.json`, uid `traefik-access-logs`)

An investigation dashboard with a small Prometheus header (request rate,
5xx ratio, P95 latency) and a large Quickwit logs panel for the
`traefik-access_logs-v0_1` index. The P95 latency tile excludes hijacked
WebSocket upgrades (`code="0"`), whose duration is the whole connection
lifetime rather than request latency. The only dashboard template variable besides
the Prometheus datasource is `logs_datasource`, scoped by a regex to the
provisioned `quickwit-traefik-access` datasource name. The logs panel target
uses the literal query `*`; the Quickwit plugin 0.6.3 Lucene-escapes string
template-variable interpolation, so a free-form query textbox would break
queries. Edit the query directly in the panel editor or Explore.

Example Quickwit queries:

```text
http.response.status_code:>=500
http.response.status_code:>=500 AND traefik.router:grafana@kubernetescrd
traefik.router:grafana@kubernetescrd
url.query:from
url.query:REDACTED
user_agent.original:Mozilla
client.address:203.0.113.10
http.server.request.duration:>1.0
```

The text fields use the default tokenizer with `record: basic`, so phrase
queries (quoted multi-token strings) are not supported. The panel displays up
to 200 records in descending time order and enables the log details view.

### Immich (`home/immich-overview.json`, uid `immich-overview`)

The Immich dashboard is provisioned from GitOps and uses `$datasource`:

- **Health stats** show built-in metrics target up state (matching
  `ImmichMetricsDown`, independent of which telemetry series exist), available
  `immich-server` replicas, Ready pod percentage, and Traefik ingress request
  totals, 5xx ratio (orange 1%, red 5%), and P95 latency (orange 2s, red 5s) over
  the selected dashboard range.
- **Ingress (Traefik)** panels use `traefik_router_requests_total` and
  `traefik_router_request_duration_seconds_bucket` filtered by
  `exported_service=~"$namespace-.*immich.*"` for requests by method/status,
  request rate by router, P50/P95/P99 latency, and a 4xx/5xx table. Latency
  quantiles suppress `NaN` during zero-traffic windows and draw threshold lines
  at 2s and 5s (5s matches `ImmichHighLatencyP95`). These panels work without
  Immich's built-in telemetry being scraped.
- **Resources and pods** cover container CPU/memory, kube-state pod
  placement/readiness, container restarts, and PVC usage. Kube-state series use
  `exported_namespace` and `exported_pod`; kubelet series keep
  `namespace`/`pod`. Volume usage draws yellow 80% and red 85% threshold lines
  matching `ImmichLibraryVolumeAlmostFull` (`libraryVolumeUsageThreshold: 0.85`).
- **Logs** shows recent Quickwit container logs scoped to the selected
  namespace (`kubernetes.pod_namespace:$namespace`); edit the Lucene query to
  filter for errors.
- **Application telemetry** (built-in metrics, `metrics-ms` and `metrics-api`):
  - Headline stats: `immich_users_total` users, active queue jobs
    (`immich_queues_*_active`), failed jobs in range, and `service_version` from
    `target_info`. Failed-job stats wrap `sum(increase(...))` with `or vector(0)`
    because Immich only creates `immich_jobs_<job>_failed_total` counters after
    the first failure of that job.
  - Queue and job panels extract queue and job names from Immich's encoded
    metric names (`immich_queues_<queue>_{active,completed_total}` and
    `immich_jobs_<job>_<status>_total`) with `label_replace`. `rate(...)` uses
    a `[$__rate_interval:$__interval]` subquery so `__name__` is still present
    for `label_replace` (`rate()` itself strips `__name__`). The `status` panel
    sums by `(status, pod)` inside the subquery because multiple job
    counters share `status` and would otherwise produce duplicate label
    sets inside `rate()` (`vector cannot contain metrics with the same
    labelset`). Failed jobs are listed over the selected range.
- **Host and scrape target telemetry**: Immich's OpenTelemetry `host-metrics`
  scope exports **node-level OS** metrics (`system_cpu_utilization`,
  `system_memory_utilization`, `system_network_io_total`), not process-level
  `process_cpu_utilization`/`process_memory_usage`. The dashboard charts host
  CPU busy fraction (`1 - idle`), host memory used fraction, host network
  receive/transmit rate (from `metrics-api` only to avoid double counting), and
  a `target_info` pod/version table. Container CPU and memory remain in
  **Resources and pods**.

What this Immich version (`4.0.1`) does and does not export:

- It **does not export** `http_server_request_duration_*`, so there are no
  built-in HTTP RED panels (API 5xx and latency alerts and panels use Traefik
  ingress instead). Immich v4 also does not populate `http_route`.
- Repository operation histograms (`immich_*_duration_bucket`) require `repo`
  in `metrics.telemetryInclude`; the chart defaults to `api,host,job`, so the
  repository duration table is omitted rather than shown permanently empty.

The `namespace` variable is derived from kube-state deployment metrics
(single-select, defaulting to `immich-dev`), so every panel works from
`$namespace` alone without depending on `target_info` being present. The
ServiceMonitor fixes `job` to `immich`. `logs_datasource` is scoped to the
provisioned `quickwit-prod` datasource.

The Immich chart is deployed through the app-of-apps `immich` Application in
`apps/values.yaml` (project `immich`, namespace `immich-dev`). Its default
values enable telemetry, the metrics endpoints (8081/8082), a ServiceMonitor,
and the Immich PrometheusRule. The Application adopts the existing manually
Helm-installed release with pruning disabled and resources preserved on
deletion so existing PVCs are not deleted.

### Spegel (`platform/spegel-overview.json`, uid `spegel-overview`)

The Spegel dashboard tracks the P2P registry mirror across all nodes:

- **Fleet health** shows metrics target up percentage, Ready pod percentage,
  five-minute mirror hit ratio, mirror request rate, total advertised keys, and
  P95 peer-resolution latency.
- **Mirror activity** plots `spegel_mirror_requests_total` by `registry` and
  `cache` (`hit` vs `miss`), per-pod hit rates, and range totals by registry or
  pod.
- **Peer and node health** shows `spegel_advertised_keys` per node, age of
  `spegel_mirror_last_success_timestamp_seconds`, and quantiles/rate of
  `spegel_resolve_duration_seconds`.
- **Spegel runtime** shows selected Spegel container CPU/memory, a pod-to-node
  table from `kube_pod_info` joined with readiness, and restart counts.
- **Logs** queries Quickwit for `kubernetes.pod_namespace:spegel AND
  message:error`.

The `namespace` and `job` variables are single-select and derived from Spegel
metrics, so runtime and pod panels stay scoped to the Spegel namespace. The
`pod` variable can select individual Spegel pods or All; `logs_datasource` is
scoped to the provisioned `quickwit-prod` datasource.

## Alert rules

Alerts are PrometheusRules selected by the repository's
`metrics.uplink.io/monitor: prometheus` label and routed through the existing
Alertmanager. Grafana dashboards visualize the underlying metrics; they do not
own alert evaluation.

Label conventions that alert selectors must respect (see
[Metric label contract](metric-label-contract.md)):

- **kube-state-metrics (`kube_*` resource metrics):** the scrape target owns
  `namespace` (`monitoring`), `pod`, and `container`; the monitored object is
  `exported_namespace`, `exported_pod`, and `exported_container`.
- **cert-manager (`certmanager_certificate_*`):** `namespace` is the cert-manager
  target namespace; the Certificate's namespace is `exported_namespace`.
- **kubelet (`kubelet_volume_stats_*`) and `up`:** `namespace` is the real target
  namespace.
- Rules backed by a Grafana dashboard carry a `dashboard` annotation with the
  dashboard URL (`https://grafana.infra.rwx.im/d/<uid>`) and include that URL in
  their `description` so Alertmanager's ntfy template displays a clickable link
  (ntfy's built-in `alertmanager` template renders `summary` and `description`).

### Traefik rules

Defined in [`traefik/values.yaml`](../traefik/values.yaml) under
`traefik.metrics.prometheus.prometheusRule`:

| Alert | Condition | For |
| --- | --- | --- |
| `TraefikDown` | `up{job="traefik"} == 0 or absent(...)` | 5m |
| `TraefikHigh5xxRate` | Per `(router, exported_service)`, 5xx ratio > 5% and total request rate > 0.02 req/s | 10m |
| `TraefikHighLatencyP95` | Per `(router, exported_service)`, P95 request duration > 1s and total request rate > 0.2 req/s (Grafana router `grafana-.*` excluded; hijacked WebSocket lifetimes, `code="0"`, excluded from the quantile) | 10m |

Per-route rules group by `exported_service` (Traefik's backend service) rather
than `service`, because the scrape target sets `service="traefik-metrics"` and
renames the exporter's label to `exported_service`. All three link to the
`Traefik / Overview` dashboard via `dashboard` annotations.

The minimum traffic condition prevents a single failed request from producing
a 100% error-rate or latency alert. The latency guard is higher
(`0.2 req/s`, ~12 req/min) than the 5xx guard (`0.02 req/s`): low-traffic
applications can legitimately take 1–2s on large index-page requests or when
the app refreshes its cache, while sustained latency on an actively used route
still alerts. 5xx errors remain sensitive at `0.02 req/s`, so a failing route
on low traffic still alerts once the 5% ratio exceeds the threshold for 10m.
The latency alert excludes the Grafana router (`router!~"grafana-.*"`): while
any auto-refreshing dashboard is open, Grafana handles several `/api/ds/query`
calls per second whose P95 is inherently around 1s for ad-hoc PromQL range
queries. Without the exclusion, keeping dashboards open trips the latency
warning against the monitoring UI itself. Grafana availability remains covered
by `TraefikHigh5xxRate` (which still applies to the Grafana router) and its
component/target alerts. Thresholds are tuning candidates after the first
baseline period; the expressions intentionally stay per-route so one failing
application does not hide behind healthy traffic.

### Vector and Quickwit rules

Defined in [`vector/values-aggregator.yaml`](../vector/values-aggregator.yaml)
and rendered by
[`vector/templates/prometheusrule.yaml`](../vector/templates/prometheusrule.yaml):

| Alert | Condition |
| --- | --- |
| `VectorTargetDown` | `up` is 0 or absent for `vector-agent` or `vector-aggregator` for 5m |
| `VectorComponentErrors` | Component errors recur continuously for 10m (5m lookback); one-off errors are intentionally handled by discard/loss alerts |
| `VectorEventsDiscarded` | Non-intentional discards increase over 5m, held for 1m |
| `TraefikAccessLogNormalizationDiscarded` | `normalize_traefik_access` intentional aborts increase over 5m, held for 1m |
| `TraefikAccessLogIngressRejected` | Vector rejects Traefik OTLP log requests (`traefik_otel` `request_failed` errors, e.g. an undecodable protobuf batch) over 5m, held for 1m |
| `VectorBufferNearFull` / `VectorBufferCritical` | Buffer utilization > 80% for 10m / > 95% for 5m |
| `TraefikAccessLogPipelineStalled` | Traefik traffic > 0 while the access sink's 2m send rate is 0 or absent, held for 8m (~10m total) |
| `QuickwitAccessLogIndexErrors` | Any non-`valid` `docs_processed_status` (`doc_mapper_error`, `json_parse_error`, `otlp_parse_error`, `transform_error`) increases over 5m, held for 1m |
| `QuickwitAccessLogIndexStalled` | Vector sends access logs while Quickwit's 2m valid processed-doc rate is 0 or absent, held for 8m (~10m total; confirms parsing/mapping, not split publication/searchability) |
| `QuickwitDown` | `up{job="quickwit"}` is 0 or absent for 5m |

Single-event loss alerts use a 1-minute hold so one rejected batch or abort
remains visible long enough to fire within the 5-minute range window. Stalled
alerts use a 2-minute rate window plus an 8-minute hold, giving roughly
10-minute detection after sends stop. Processed-doc metrics do not prove splits
were committed/uploaded/searchable; use a synthetic ingest-and-search check if
search freshness becomes an SLO.

The pipeline-health rules are enabled only on the `vector-aggregator` release,
not `vector-agent`, and cover metrics from both roles. The
`vector-aggregator` AppProject must allow `monitoring.coreos.com/PrometheusRule`.

The existing `QuickwitSustainedHighThroughput` rule in
[`quickwit/values.yaml`](../quickwit/values.yaml) remains enabled separately
and also carries the Prometheus selector label.

### Spegel rules

Defined in [`spegel/templates/prometheusrule.yaml`](../spegel/templates/prometheusrule.yaml)
and controlled by `monitoring.prometheusRule` in
[`spegel/values.yaml`](../spegel/values.yaml). The wrapper renders the
PrometheusRule only when the upstream `spegel.serviceMonitor.enabled` is true,
so the kind e2e values (which disable the ServiceMonitor because the CRDs are
absent) do not try to apply it. The rule uses the daemonset fullname for the
Prometheus job/daemonset and the release namespace, and selects kube-state
series through `exported_namespace`/`exported_pod`.

| Alert | Condition | For |
| --- | --- | --- |
| `SpegelTargetDown` | Metrics target `up == 0` or absent for the Spegel job | 5m |
| `SpegelDaemonSetNotReady` | `kube_daemonset_status_number_unavailable > 0` | 5m |
| `SpegelPodNotReady` | A Spegel pod reports Ready condition 0 | 2m |
| `SpegelContainerRestarting` | Registry container or configuration init container restart increase > 0 in 15m | 1m |
| `SpegelHighResolveLatencyP95` | P95 `spegel_resolve_duration_seconds` above 0.1s (configurable) while resolution rate is above 0.01/s | 10m |
| `SpegelNoAdvertisedKeys` | Sum of `spegel_advertised_keys` is 0 | 30m |

### Immich rules

Defined in [`immich/templates/prometheusrule.yaml`](../immich/templates/prometheusrule.yaml)
and controlled by `metrics.prometheusRule` in
[`immich/values.yaml`](../immich/values.yaml). They render when metrics,
ServiceMonitor, and PrometheusRule are enabled. HTTP alerts use **Traefik
ingress metrics** (`traefik_router_*` filtered by
`exported_service=~"<namespace>-.*immich.*"`, matching the dashboard's Ingress
row) because the deployed Immich build's `/metrics` endpoints emit `system_*`,
`immich_jobs_*_{success,skipped}_total`, and `immich_queues_*` rather than
`http_server_request_duration_*`. HTTP alerts require at least 0.02 req/s so a
single request cannot produce a 100% error-rate or P95 alert. Kube-state
selectors use `exported_namespace`/`exported_pod`; PVC usage uses the kubelet
labels. All rules carry a `dashboard` annotation for `Immich / Overview`
(`/d/immich-overview`).

| Alert | Condition | For |
| --- | --- | --- |
| `ImmichMetricsDown` | Any `metrics-api`/`metrics-ms` endpoint has a target `up == 0`, or either endpoint is absent | 5m |
| `ImmichNoAvailableReplicas` | Server (and machine-learning, when enabled) Deployment has 0 available replicas | 5m |
| `ImmichPodNotReady` | A server or machine-learning pod reports Ready condition 0 | 2m |
| `ImmichContainerRestarting` | Server or machine-learning container restart increase > 0 in 15m | 1m |
| `ImmichHigh5xxRate` | Traefik ingress 5xx ratio to Immich > 5% with total traffic > 0.02 req/s | 10m |
| `ImmichHighLatencyP95` | Traefik ingress P95 latency to Immich > 5s with total traffic > 0.02 req/s (hijacked WebSocket lifetimes, `code="0"`, excluded) | 10m |
| `ImmichJobFailures` | Any `immich_jobs_*_failed_total` counter increases over 15m (counter appears when failures occur) | 5m |
| `ImmichLibraryVolumeAlmostFull` | Chart-managed library PVC usage > 0.85 (configurable) | 15m |

## Dashboard validation

[`hack/ci/validate-dashboards.py`](../hack/ci/validate-dashboards.py) enforces:

- Stable dashboard `uid`, title, panel IDs, no legacy `table-old` panels.
- A required Prometheus `datasource` template variable with `current=default`
  or a variable reference.
- Additional datasource variables must use the
  `quickwit-quickwit-datasource` plugin, select a datasource name declared in
  `grafana/templates/configmap.datasources.yaml`, and have a `current` value
  that **fully matches** the variable's `/regex/`. `default` is not accepted
  for these variables.
- Provisioned datasource entries must declare unique `name` and `uid` fields;
  each Quickwit variable's current value must exactly match a provisioned
  datasource name.
- Panels (including panels nested inside row/collapsible groups) and targets
  must reference a declared datasource variable (with a matching datasource
  `type`) or a built-in datasource. Prometheus targets need `expr`; expression
  targets need `expression`; Quickwit targets need a non-empty `query` and
  `metrics` entries with a supported `type` (currently `logs`, e.g.
  `{"type":"logs","id":"1"}`). Non-data panels (`row`, `text`, `alertlist`)
  may omit a datasource and targets.

The dashboard validator runs unconditionally on every pull request and push to
main in the manifest validation workflow.

Run it directly or through mise:

```bash
python3 hack/ci/validate-dashboards.py
mise run validate:dashboards
```
