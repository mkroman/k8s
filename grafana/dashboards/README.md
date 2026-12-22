# Grafana dashboards

These dashboards are provisioned in production by the Grafana chart's dashboard
sidecar. The sidecar watches ConfigMaps labelled `grafana.com/dashboard: "true"`
(see `sidecar.dashboards` in `../values.yaml`). The files in this directory are
packaged into one ConfigMap per domain folder by
`../templates/configmap-dashboards.yaml`; each ConfigMap carries a
`grafana_folder` annotation, and the sidecar provider uses
`foldersFromFilesStructure: true` to place the dashboards in the matching
Grafana folder.

The kind values disable the dashboard sidecar, so these dashboards are
production-only for now. In production the sidecar provider is pinned to
Grafana org 2 (`grafana.sidecar.dashboards.provider.orgid`), matching
`users.auto_assign_org_id`.

## Folder and file layout

Folders group dashboards by operational domain, and files are named
`<service>-<view>.json` in lowercase kebab case. The dashboard title uses the
matching `Service / View` format.

| Folder | File | Dashboard title | UID |
| --- | --- | --- | --- |
| `observability/` | `grafana-metrics.json` | Grafana / Metrics | `isFoa0z7k` |
| `observability/` | `prometheus-stats.json` | Prometheus / Stats | `UDdpyzz7z` |
| `observability/` | `thanos-overview.json` | Thanos / Overview | `0cb8830a6e957978796729870f560cda` |
| `observability/` | `thanos-store.json` | Thanos / Store | `e832e8f26403d95fac0ea1c59837588b` |
| `observability/` | `quickwit-indexers.json` | Quickwit / Indexers | `quickwit-indexers` |
| `observability/` | `quickwit-metastore.json` | Quickwit / Metastore | `quickwit-metastore` |
| `observability/` | `quickwit-searchers.json` | Quickwit / Searchers | `quickwit-searchers` |
| `observability/` | `logs-pipeline-health.json` | Logs / Pipeline health | `vector-log-pipeline` |
| `platform/` | `cluster-overview.json` | Cluster / Overview | `cluster-overview` |
| `platform/` | `argocd-overview.json` | Argo CD / Overview | `LCAgc9rWz` |
| `platform/` | `argocd-notifications.json` | Argo CD / Notifications | `3qXvXigMz` |
| `platform/` | `cert-manager-overview.json` | cert-manager / Overview | `cert-manager-overview` |
| `platform/` | `cert-manager-controller.json` | cert-manager / Controller | `cert-manager-controller` |
| `platform/` | `longhorn-overview.json` | Longhorn / Overview | `2BCgsldGz` |
| `platform/` | `spegel-overview.json` | Spegel / Overview | `spegel-overview` |
| `networking/` | `traefik-overview.json` | Traefik / Overview | `traefik-red` |
| `networking/` | `traefik-access-logs.json` | Traefik / Access logs | `traefik-access-logs` |
| `data/` | `cloudnative-pg-overview.json` | CloudNativePG / Overview | `cloudnative-pg` |
| `data/` | `redis-overview.json` | Redis / Overview | `R7HGKm27z` |
| `data/` | `nats-server.json` | NATS / Server | `dear6lohh2s5cb` |
| `data/` | `nats-jetstream.json` | NATS / JetStream | `yQUo5l17k` |
| `home/` | `home-climate.json` | Home / Climate | `debx8e090jk00f` |
| `home/` | `immich-overview.json` | Immich / Overview | `immich-overview` |

## Datasource convention

Dashboard panels use the dashboard variable `datasource`:

```json
{ "type": "prometheus", "uid": "$datasource" }
```

The variable is a Prometheus datasource variable with `current` set to
`default`, so it resolves to the default Prometheus datasource in each
environment. The variable name matches the active ArgoCD, Quickwit, and Thanos
dashboards; the `default` value matches the Thanos dashboards. No datasource
UID is embedded in the repository.

Dashboards with Quickwit logs panels add a `logs_datasource` variable for the
`quickwit-quickwit-datasource` plugin. Its current value must name a datasource
declared in `grafana/templates/configmap.datasources.yaml` and fully match a
`/regex/`; it never embeds a datasource UID. `validate-dashboards.py` rejects
`default` for this variable and verifies panel datasource types.

## Tags

Every dashboard carries:

- **Component tags** naming the software it monitors or relies on:
  `argocd`, `cert-manager`, `cloudnativepg`, `grafana`, `home`, `immich`,
  `longhorn`, `nats`, `prometheus`, `quickwit`, `redis`, `spegel`, `thanos`,
  `traefik`, `vector`
- **Capability tags** for cross-cutting search:
  - `logs` for log search and log-pipeline dashboards
  - `metrics` for metric-backed dashboards

Do not add methodology or implementation tags such as `red`, `thanos-mixin`,
`indexer`, `metastore`, or `searcher`; the folder and title already identify
the domain and view. Keep tags stable when titles or folders change. Every
dashboard has a short description explaining its purpose.

## Updating a dashboard

1. Edit the JSON file in the appropriate domain directory.
2. Run `./hack/ci/validate-dashboards.py` from the repository root.
3. Open a pull request and let Argo/Helm sync the change.
4. Verify the dashboard UID, folder, and panels in Grafana after sync.

CI runs the validator unconditionally on every pull request and push to main.
Do not re-import these dashboards through the Prometheus plugin's "Import
dashboards" action; that would re-create the plugin-managed copies and may
restore the old `Prometheus` datasource reference.

## Notes

- The cert-manager dashboards use `exported_namespace` for Certificate and
  Issuer namespaces because the scrape target owns the `namespace` label on
  cert-manager metrics. `cert-manager / Overview` links to
  `cert-manager / Controller` for controller, webhook, and cainjector runtime
  health; the controller dashboard links back.
- The Spegel and Immich workload panels use `exported_namespace` and
  `exported_pod` on kube-state-metrics series for the same target-label reason;
  pod metrics from kubelet/cAdvisor keep the normal `namespace` and `pod`
  labels.
- `spegel-overview.json` selects namespaces, Prometheus jobs, and pods from the
  Spegel metrics themselves and joins `kube_pod_info` to map pods to nodes.
  Namespace and job variables are single-select so runtime and pod panels never
  expand to other workloads.
- `immich-overview.json` selects its namespace from kube-state deployment
  metrics and its job from the OpenTelemetry `target_info` metric
  (`service_name="immich"`). Traefik ingress and Kubernetes/log panels stay
  visible, while built-in API/job/process/repository telemetry lives in
  collapsed rows that require the chart's metrics endpoints and ServiceMonitor
  to be scraped. The repository-latency panel additionally requires the opt-in
  `repo` telemetry group; the chart defaults to `api,host,job` to avoid
  per-method histogram cardinality.
- `longhorn-overview.json` is the upstream Longhorn example dashboard from
  grafana.com/17626, normalized to the `$datasource` convention and
  `Longhorn / Overview` title, with refresh set to `1m` and default window
  `now-1h` instead of `5s`/`now-5m`. Its metrics require Prometheus to be allowed
  to scrape Longhorn TCP 9500 via `longhorn` `networkPolicies.metricsScrapeSources`
  (see [`longhorn/README.md`](../../longhorn/README.md)).
- The CloudNativePG dashboard's cluster variable derives the PostgreSQL cluster
  from the CNPG pod name so it is independent of the platform `cluster` external
  label; see [`docs/metric-label-contract.md`](../../docs/metric-label-contract.md).
- The old manually-imported `Redis / Overview` and legacy `Traefik` dashboards
  were removed after replacing them with `redis-overview.json` and the
  repo-managed `traefik-overview.json` / `traefik-access-logs.json`.
- `id` and `version` are intentionally omitted from the JSON files so the
  dashboard is identified by its stable UID.

See [`docs/grafana-monitoring.md`](../../docs/grafana-monitoring.md) for
dashboard descriptions, alert rules, and query examples.
