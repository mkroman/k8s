# Alertmanager

Alertmanager receives Prometheus alert notifications, groups and inhibits
them, and delivers them to **ntfy.sh**. It is deployed by the `monitoring` Argo
CD Application in namespace `monitoring` and is excluded from kind e2e overlays.

## Delivery pipeline

1. Prometheus CR (`monitoring/prometheus/overlays/production/patches/prometheus.yaml`)
   discovers Alertmanager via `spec.alerting.alertmanagers`:
   - `name: alertmanager` — this is the **Endpoints object name** (from Service
     `alertmanager` in `manifests/service.yaml`), **not** the `Alertmanager` CR
     name (`cluster`). Referencing `cluster` discovers zero endpoints.
   - `namespace: monitoring`, `port: web` (TCP 9093).
2. Alertmanager CR (`manifests/alertmanager.yaml`) uses
   `spec.alertmanagerConfiguration.name: cluster`, which makes the global
   `AlertmanagerConfig` in `manifests/alertmanagerconfig.yaml` the main config
   without enforcing `namespace="monitoring"` on routes or inhibition rules.
3. `AlertmanagerConfig` routes alerts to `webhookConfigs` (`sendResolved: true`)
   using `urlSecret` referencing key `url` in Secret `alertmanager-notify`.

## ntfy.sh secret prerequisite (OnePasswordItem)

`manifests/onepassworditem.yaml` asks the 1Password Connect Operator (which
watches all namespaces) to create Secret `alertmanager-notify` (type `Opaque`)
in namespace `monitoring` from a 1Password item.

**Before merging/syncing, create this item in 1Password:**

- **Vault:** `Cluster`
- **Item title:** `alertmanager-notify` (must not contain `/`; if it does, the
  Operator needs the 26-character item ID in `spec.itemPath` instead)
- **Item type:** Password or Login (Secret type stays `Opaque` — do not set
  `OnePasswordItem` `type` to `kubernetes.io/basic-auth` unless `username` and
  `password` fields exist)
- **Field labeled exactly `url`** (custom text or URL field, label lowercase
  `url` so the Secret key is `url`):
  `https://ntfy.sh/<topic>?template=alertmanager`

`?template=alertmanager` enables ntfy's built-in Alertmanager webhook template,
which renders `🚨 Alert: <name>` / `✅ Resolved: <name>` titles and includes each
alert's summary, description, severity, and source link. The ntfy topic acts as
the publishing password, so it lives only in 1Password, never in Git.

Optional ntfy priority tuning (the pre-defined `alertmanager` template does not
set `priority`, so a URL query parameter applies):
- Default URL priority is `3` (`default`).
- To change push priority per severity, add separate keys in the same
  `OnePasswordItem` Secret (for example field labels `url` for warnings and
  `critical_url` with `&priority=urgent` for critical) and point the respective
  receiver's `urlSecret.key` at them.

If the item is missing or the `url` key is absent, Prometheus Operator logs a
missing-secret error and keeps the previous generated config until the Secret
appears; it reconciles automatically once `OnePasswordItem` materializes the
Secret (operator runs with
`--watch-referenced-objects-in-all-namespaces=true`).

## Routing, grouping, and inhibition

- Root route receiver: `default` (catches alerts without a `severity` label).
- `groupBy: [alertname, severity, cluster]` — uses labels present on all rules
  (`context` is not set on Renovate and `QuickwitSustainedHighThroughput`).
- `groupWait: 30s`, `groupInterval: 5m`.
- Routes by `severity` (`matchType: "="`):
  - `critical` → `critical` receiver, `repeatInterval: 2h`
  - `warning` → `warning` receiver, `repeatInterval: 12h`
  - anything else → `default` receiver, `repeatInterval: 6h`
- Inhibition: firing `critical` alerts inhibit `warning` alerts with the same
  `alertname`.

## Alertmanager UI

Exposed at **https://alertmanager.infra.rwx.im** via Traefik `IngressRoute`
`alertmanager-https` in `monitoring/ingress/`:

- TLS: `tls.secretName: wildcard-infra-rwx-im-tls` on `IngressRoute`
  `alertmanager-https`. This repository does **not** create that Secret: it is
  assumed to already exist in namespace `monitoring` as a pre-provisioned
  wildcard (`*.infra.rwx.im`) `kubernetes.io/tls` Secret (for example synced via
  `kubernetes-replicator` or copied from cert-manager). Ensure that Secret
  exists before or with the sync; Traefik picks it up once present.
- Auth: reuses the existing `prometheus-auth` basic-auth `Middleware` and
  `prometheus-basic-auth` Secret (same credentials as Prometheus UI).
- `externalUrl` on the `Alertmanager` CR is set to
  `https://alertmanager.infra.rwx.im` so generated links are reachable.

Prometheus sends alerts directly to Alertmanager pod endpoints (port `web`,
9093), not through the ingress route, so basic auth does not affect alert
delivery. Cluster gossip uses the operator-managed headless service on port
9094 and is likewise unaffected.

## Verifying after sync

Run these against Prometheus (Grafana Explore on `prometheus-prod`):

```promql
# Must be 3 on each Prometheus replica (was 0 before the Endpoints name fix):
prometheus_notifications_alertmanagers_discovered

# Increases once notifications are delivered to ntfy.sh:
sum(increase(alertmanager_notifications_total[1h]))

# Must stay 0 (or fail per integration):
sum(increase(alertmanager_notifications_failed_total[1h]))
```

Also confirm in Alertmanager (`/-/status`) that the config `route.receiver` is
the generated default receiver and its child routes include `critical` and
`warning` receivers (operator namespaces receiver names as
`monitoring/<name>`).
