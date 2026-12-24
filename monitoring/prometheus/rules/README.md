# Platform baseline PrometheusRules

This directory holds cross-component **baseline `PrometheusRule` alerts** that
do not belong to a single workload chart's template, or where a workload chart
does not ship its own rules.

## Placement and selection

- The `monitoring/prometheus/rules/` Kustomization sets `namespace: monitoring`
  and applies `metrics.uplink.io/monitor: prometheus` and
  `app.kubernetes.io/part-of: monitoring` via a `labels:` transformer (same
  pattern as `monitoring/prometheus/scrape/kustomization.yaml`).
- It is included **only** by `monitoring/prometheus/overlays/production`
  (`- ../../rules`), **not** by `overlays/kind` or `prometheus/overlays/kind`.
  This keeps kind e2e free of production-only dependencies and alert state.
  (`monitoring/tests/e2e.yaml`'s `applications.monitoring.prometheus_targets.jobs`
  is unchanged because no new scrape targets are added.)
- Prometheus CR selectors (`monitoring/prometheus/base/manifests/prometheus.yaml`)
  match `ruleSelector: {matchLabels: {metrics.uplink.io/monitor: prometheus}}`
  and `ruleNamespaceSelector: {matchLabels: {}}` (all namespaces), so rules in
  namespace `monitoring` are evaluated.
- The `monitoring` AppProject (`namespaceResourceBlacklist: []`, destination
  `monitoring`) already permits `PrometheusRule` objects in namespace
  `monitoring` — no AppProject changes are needed.
- Alerts are evaluated by Prometheus and delivered by Alertmanager (configured
  in `monitoring/alertmanager/`). Grafana dashboards visualize metrics only.

## Label conventions in selectors

Every rule here was checked against live series in production before being
added. When editing selectors, preserve the repo's label contract
([`docs/metric-label-contract.md`](../../docs/metric-label-contract.md)):

- **kube-state-metrics (`kube_*`):** use `exported_namespace`, `exported_pod`,
  `exported_container` for the monitored object's identity. `namespace`, `pod`,
  and `container` are the scrape target's (`monitoring` / KSM pod). The `name`,
  `deployment`, `job_name`, `condition`, `phase`, and `health_status` labels do
  not collide with target labels. Exception: `argocd_app_info` and
  `certmanager_certificate_*` are scraped from their own controllers — on
  `argocd_app_info`, `namespace="argocd"` is the Application CR namespace; on
  `certmanager_certificate_*`, `namespace` is `cert-manager` and the
  Certificate namespace is `exported_namespace`.
- **Exporter/operator/kubelet metrics (`up`, `kubelet_volume_stats_*`,
  `cnpg_*`, `barman_cloud_*`, `redis_*`, `nats_*`):** `namespace` and `job` are
  target labels.

## Rules in this directory

Every rule carries `severity`, `context`, `summary`, `description`, and a
`dashboard` annotation pointing at an existing Grafana dashboard (stable UIDs
from `grafana/dashboards/README.md`), with the URL also in `description` so the
ntfy built-in `alertmanager` template displays it. `AlertmanagerConfig` groups
by `[alertname, severity, cluster]` and routes `critical` (`repeatInterval: 2h`)
and `warning` (`repeatInterval: 12h`).

### Alerting pipeline (`prometheusrule.alerting.yaml`)

| Alert | Condition | For | Severity |
| --- | --- | --- | --- |
| `AlertmanagerDiscoveryMissing` | `prometheus_notifications_alertmanagers_discovered == 0` | 5m | critical |
| `AlertmanagerDown` | `up{job="alertmanager"} == 0 or absent(...)` | 5m | critical |
| `AlertmanagerNotificationsFailing` | `sum(increase(alertmanager_notifications_failed_total[15m])) > 0` | 5m | warning |

`AlertmanagerDiscoveryMissing` is the self-guard for the failure mode where
Prometheus runs healthily but delivers zero alerts.

### Longhorn (`prometheusrule.longhorn.yaml`)

| Alert | Condition | For | Severity |
| --- | --- | --- | --- |
| `LonghornTargetDown` | `up{job="longhorn-backend"} == 0 or absent(...)` | 10m | warning |

### cert-manager (`prometheusrule.cert-manager.yaml`)

| Alert | Condition | For | Severity |
| --- | --- | --- | --- |
| `CertificateNotReady` | `condition="False"` readiness value `== 1` per `(exported_namespace, name)` | 30m | warning |
| `CertificateExpiringSoon` | Minimum time to expiry `< 7d` | 1h | warning |
| `CertificateExpiringCriticallySoon` | Minimum time to expiry `< 48h` | 30m | critical |

`StalwartCertificateExpiringSoon` (Stalwart chart, 14-day threshold) also
watches Stalwart's own certificate; `CertificateExpiringSoon` here is the
cluster-wide 7-day backstop.

### CloudNativePG / PostgreSQL (`prometheusrule.cloudnative-pg.yaml`)

Targets the `postgres` cluster in namespace `rwx` (`job="rwx/postgres-cluster"`).

| Alert | Condition | For | Severity |
| --- | --- | --- | --- |
| `PostgresBackupStale` | `time() - max(barman_cloud_cloudnative_pg_io_last_available_backup_timestamp{namespace="rwx"}) > 26h` | 30m | warning |
| `PostgresWALArchiveFailures` | `sum(increase(cnpg_pg_stat_archiver_failed_count{namespace="rwx"}[15m])) > 0` | 5m | warning |
| `PostgresVolumeAlmostFull` | `kubelet` PVC usage on `namespace="rwx"` volumes `> 85%` | 15m | warning |
| `PostgresTargetDown` | `up{job="rwx/postgres-cluster"} == 0 or absent(...)` | 5m | warning |
| `PostgresOperatorTargetDown` | `up{job="cnpg-system/cnpg-controller-manager"} == 0 or absent(...)` | 5m | warning |

Backup metric note: `ScheduledBackup` uses the **`barman-cloud.cloudnative-pg.io`
plugin** (`method: plugin`). In plugin mode the legacy
`cnpg_collector_last_available_backup_timestamp` stays `0`; use
`barman_cloud_cloudnative_pg_io_last_available_backup_timestamp`.

### Argo CD (`prometheusrule.argocd.yaml`)

| Alert | Condition | For | Severity |
| --- | --- | --- | --- |
| `ArgoCDApplicationDegraded` | `argocd_app_info{health_status="Degraded"} == 1` | 15m | warning |
| `ArgoCDApplicationOutOfSync` | `argocd_app_info{sync_status="OutOfSync"} == 1` | 6h | warning |
| `ArgoCDComponentTargetDown` | `up` == 0 for Argo CD component jobs | 10m | warning |

### Prometheus and Thanos (`prometheusrule.prometheus-thanos.yaml`)

| Alert | Condition | For | Severity |
| --- | --- | --- | --- |
| `PrometheusTargetDown` | `up{job="prometheus"} == 0 or absent(...)` | 5m | critical |
| `PrometheusWALCorruption` | `increase(prometheus_tsdb_wal_corruptions_total[15m]) > 0` | 5m | critical |
| `PrometheusRuleEvaluationsFailing` | `increase(prometheus_rule_evaluation_failures_total[15m]) > 0` | 15m | warning |
| `PrometheusCompactionFailing` | `increase(prometheus_tsdb_compactions_failed_total[15m]) > 0` | 15m | warning |
| `ThanosTargetDown` | `up` == 0 on `thanos-compact`, `thanos-query`, `thanos-sidecar`, `thanos-store` | 10m | warning |
| `ThanosCompactorFailing` | `increase(thanos_compact_group_compactions_failures_total[15m]) > 0` | 15m | warning |

### Redis and NATS (`prometheusrule.redis-nats.yaml`)

| Alert | Condition | For | Severity |
| --- | --- | --- | --- |
| `RedisTargetDown` | `up{job="redis-metrics"} == 0 or absent(...)` | 5m | warning |
| `RedisEvictingKeys` | `sum(increase(redis_evicted_keys_total[15m])) > 0` | 15m | warning |
| `RedisRejectingConnections` | `sum(increase(redis_rejected_connections_total[15m])) > 0` | 5m | warning |
| `NATSTargetDown` | `up{job="nats/nats"} == 0 or absent(...)` | 5m | warning |
| `NATSSlowConsumers` | `sum(increase(nats_varz_slow_consumers[15m])) > 0` | 5m | warning |
| `NATSJetStreamStorageHigh` | JetStream storage / max storage `> 0.85` | 15m | warning |

Event counters like `increase(..._failed_total)` and `discarded_events_total`
are not guarded by `absent()` on purpose: failure/discard counters may only be
registered after an event occurs, so an absent counter is healthy for them.
`absent()` is only used on telemetry liveness (`up`) rules.

## Known scrape gaps these rules make visible

- **`job="longhorn-backend"`**: all 6 Longhorn manager scrape targets have been
  `up == 0` (10s scrape timeouts at `scrape_duration_seconds ≈ 10.000s`) for over
  a week. `LonghornTargetDown` is expected to fire immediately once rules sync
  and Alertmanager delivers — that is intentional visibility of a real blind
  spot, not a false positive.
  To find the root cause from a shell with cluster access:
  1. `kubectl -n longhorn-system get networkpolicy` (check whether Cilium
     policies drop ingress from `monitoring` to `longhorn-manager` TCP 9500).
  2. From a debug pod in `monitoring`, test HTTP reachability to a manager pod
     IP on port 9500 (`curl -v --max-time 12 http://<pod-ip>:9500/metrics`).
  3. Check `longhorn-manager` logs/listeners and the upstream ServiceMonitor
     (`port: manager`, `longhorn/values.yaml` `metrics.serviceMonitor`).
- **`job="stalwart"`**: `up{job="stalwart"} == 0` with ~0.5ms scrape duration is
  **expected** while `metrics.exporter.enabled: false` in
  `stalwart/values-prod.yaml` — Stalwart returns HTTP 404 on `/metrics/prometheus`
  until its Prometheus exporter is enabled in Stalwart's database
  (`stalwart/README.md` has the `prometheus` config block using
  `/etc/stalwart/metrics/password`). Enable the exporter in Stalwart DB first,
  then set `metrics.exporter.enabled: true` in `stalwart/values-prod.yaml` so
  `StalwartDown` and `StalwartQueueBacklog` turn on. No generic `stalwart` target
  alert is duplicated here.

## Verifying after sync

In Grafana Explore (`prometheus-prod`):

```promql
# All rules loaded (new rule group names should appear):
count by (rule_group) (prometheus_rule_group_rules{job="prometheus"})

# No failing rule evaluations:
sum(increase(prometheus_rule_evaluation_failures_total[15m]))
```

Note that dashboards and provisioned dashboards are not modified by adding these
rules; dashboard-side alert markers and threshold links are handled in the
dashboard work.
