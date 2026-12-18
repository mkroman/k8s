# Grafana dashboards

These dashboards are provisioned in production by the Grafana chart's dashboard
sidecar. The sidecar watches ConfigMaps labelled `grafana.com/dashboard: "true"`
(see `sidecar.dashboards` in `../values.yaml`). The files in this directory are
packaged into that ConfigMap by `../templates/configmap-dashboards.yaml`.

The kind values disable the dashboard sidecar, so these dashboards are
production-only for now. In production the sidecar provider is pinned to
Grafana org 2 (`grafana.sidecar.dashboards.provider.orgid`), matching
`users.auto_assign_org_id`.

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

## Updating a dashboard

1. Edit the JSON file in this directory.
2. Run `./hack/ci/validate-dashboards.py` from the repository root.
3. Open a pull request and let Argo/Helm sync the change.
4. Verify the dashboard UID and panels in Grafana after sync.

CI runs the validator unconditionally on every pull request and push to main.
Do not re-import these dashboards through the Prometheus plugin's "Import
dashboards" action; that would re-create the plugin-managed copies and may
restore the old `Prometheus` datasource reference.

## Notes

- `cloudnative-pg.json` is the "CloudNativePG" dashboard (`cloudnative-pg`).
  Its cluster variable derives the PostgreSQL cluster from the CNPG pod name so
  it is independent of the platform `cluster` external label; see
  [`docs/metric-label-contract.md`](../../docs/metric-label-contract.md).
- `grafana-metrics.json` is the "Grafana metrics" dashboard (`isFoa0z7k`).
- `prometheus-2.0-stats.json` is the "Prometheus 2.0 Stats" dashboard
  (`UDdpyzz7z`).
- `traefik.json` is the "Traefik RED" traffic dashboard (`traefik-red`).
- `vector.json` is the "Log pipeline health" dashboard (`vector-log-pipeline`).
- `traefik-access-logs.json` is the "Traefik access logs" Quickwit explorer
  (`traefik-access-logs`).
- `id` and `version` are intentionally omitted from the JSON files so the
  dashboard is identified by its stable UID.

See [`docs/grafana-monitoring.md`](../../docs/grafana-monitoring.md) for
panel descriptions, alert rules, and query examples.
