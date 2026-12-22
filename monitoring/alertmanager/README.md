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
   - `spec.externalUrl: https://prometheus.infra.rwx.im` is set so alert
     `generatorURL` values use the externally reachable Prometheus URL
     (IngressRoute `prometheus-https` in `monitoring/ingress/`) instead of the
     internal pod address (`prometheus-prometheus-...:9090`).
2. Alertmanager CR (`manifests/alertmanager.yaml`) uses
   `spec.alertmanagerConfiguration.name: cluster`, which makes the global
   `AlertmanagerConfig` in `manifests/alertmanagerconfig.yaml` the main config
   without enforcing `namespace="monitoring"` on routes or inhibition rules.
3. `AlertmanagerConfig` routes alerts to `webhookConfigs` (`sendResolved: true`)
   using `urlSecret` referencing key `url` in Secret `alertmanager-notify`.
   Alertmanager posts its standard JSON webhook body to that URL.

## ntfy.sh secret configuration (OnePasswordItem)

`manifests/onepassworditem.yaml` asks the 1Password Connect Operator (which
watches all namespaces) to create Secret `alertmanager-notify` (type `Opaque`)
in namespace `monitoring` from a 1Password item:

- **Vault:** `Cluster`
- **Item title:** `alertmanager-notify` (must not contain `/`; if it does, the
  Operator needs the 26-character item ID in `spec.itemPath` instead)
- **Item type:** Password or Login (leave `OnePasswordItem` `type` unset so the
  Secret is `Opaque`)
- **Field labeled exactly `url`** (custom text field, label lowercase `url` so
  the Secret key is `url`)

The topic name acts as the publishing password, so it must **not** be committed
to this public repository.

### Why `url` uses ntfy inline templating (`tpl=yes`), not `?template=alertmanager`

ntfy's built-in `?template=alertmanager` template produced awkward output:
`Receiver: monitoring/cluster/warning` (operator-prefixed receiver name),
`Instance: <no value>` for alerts grouped away from `instance`, an unclickable
`Source:` line, and uniform priority for critical vs warning vs resolved.

Instead, set `url` to the topic URL with **ntfy inline Go templates** in the
query parameters (`tpl=yes`, `t` title, `m` message, `p` priority, `click`
static link). URL-encode the template values (e.g. Python
`urllib.parse.urlencode`). Unencoded template pattern with `<topic>` replaced
by your topic:

- Base: `https://ntfy.sh/<topic>`
- Query parameters:
  - `tpl=yes`
  - `t`:
    `{{if eq .status "firing"}}{{if eq .groupLabels.severity "critical"}}CRITICAL: {{else}}Warning: {{end}}{{index .groupLabels "alertname"}}{{else}}Resolved: {{index .groupLabels "alertname"}}{{end}}`
  - `m`:
    `{{range .alerts}}{{.annotations.summary}}{{"\n"}}{{.annotations.description}}{{"\n"}}{{if index .annotations "dashboard"}}{{if not (contains "Dashboard:" .annotations.description)}}Dashboard: {{index .annotations "dashboard"}}{{"\n"}}{{end}}{{end}}{{"\n"}}{{end}}`
  - `p`:
    `{{if eq .status "resolved"}}2{{else if eq .groupLabels.severity "critical"}}5{{else}}3{{end}}`
  - `click`: `https://alertmanager.infra.rwx.im`

Rendered behavior:

| Alert group state | Title | ntfy priority |
| --- | --- | --- |
| Critical firing | `CRITICAL: <alertname>` | `5` (`urgent`) |
| Warning firing | `Warning: <alertname>` | `3` (`default`) |
| Resolved (any severity) | `Resolved: <alertname>` | `2` (`low` — quiet) |

- Message body contains each alert's summary and description (which carry
  `Dashboard: https://grafana.infra.rwx.im/d/<uid>` on linked rules) plus an
  extra `Dashboard:` line from the `dashboard` annotation only if the
  description does not already mention one (`contains` guard avoids printing
  duplicate dashboard URLs). No `Source:` or `Receiver:` noise is emitted.
- Tapping the notification opens `https://alertmanager.infra.rwx.im`.
- `groupLabels.severity` is always populated because `route.groupBy` includes
  `severity`. `index` and `contains` are standard/Sprig functions supported by
  ntfy templates.

If you change `url` in 1Password, the 1Password Operator updates Secret
`alertmanager-notify` in `monitoring` (subject to its polling interval unless
annotated otherwise), and Prometheus Operator reloads Alertmanager's config
automatically because it runs with
`--watch-referenced-objects-in-all-namespaces=true` (Alertmanager reloads its
mounted config via config-reloader).

## Routing, grouping, and inhibition

- Root route receiver: `default` (catches alerts without a `severity` label).
- `groupBy: [alertname, severity, cluster]` — uses labels present on all rules
  (`context` is not set on Renovate and `QuickwitSustainedHighThroughput`).
- `groupWait: 30s`, `groupInterval: 5m`.
- Routes by `severity` (`route.matchers` with `matchType: "="`):
  - `critical` → `critical` receiver, `repeatInterval: 2h`
  - `warning` → `warning` receiver, `repeatInterval: 12h`
  - anything else → `default` receiver, `repeatInterval: 6h`
- Inhibition: firing `critical` alerts inhibit `warning` alerts with the same
  `alertname`.
  - Note on CRD field names: `inhibitRules` uses **`sourceMatch`** and
    **`targetMatch`** (while `route` uses **`matchers`**). Writing
    `sourceMatchers`/`targetMatchers` passes schema checks when
    `additionalProperties` is not false, but the Kubernetes API server prunes
    those unknown fields on write — causing both a perpetual Argo CD
    `OutOfSync` diff and an inhibition rule with empty source/target matchers.

## Alertmanager UI

Exposed at **https://alertmanager.infra.rwx.im** via Traefik `IngressRoute`
`alertmanager-https` in `monitoring/ingress/`:

- TLS: `Certificate` `alertmanager.infra.rwx.im` (`monitoring/ingress/certificate.yaml`)
  issued by ClusterIssuer `letsencrypt-production` (same issuer and HTTP-01
  setup as Prometheus and Thanos Query certificates), stored in Secret
  `alertmanager.infra.rwx.im-tls` in namespace `monitoring` — no cross-namespace
  secret copying needed.
- Auth: reuses the existing `prometheus-auth` basic-auth `Middleware` and
  `prometheus-basic-auth` Secret (same credentials as Prometheus UI).
- `externalUrl` on the `Alertmanager` CR is `https://alertmanager.infra.rwx.im`.

Prometheus sends alerts directly to Alertmanager pod endpoints (port `web`,
9093), not through the ingress route, so basic auth does not affect alert
delivery. Cluster gossip uses the operator-managed headless service on port
9094 and is likewise unaffected.

## Verifying after sync

Run these against Prometheus (Grafana Explore on `prometheus-prod`):

```promql
# Must be 3 on each Prometheus replica:
prometheus_notifications_alertmanagers_discovered

# Increases once notifications are delivered to ntfy.sh:
sum(increase(alertmanager_notifications_total[1h]))

# Must stay 0:
sum(increase(alertmanager_notifications_failed_total[1h]))

# Confirm rule evaluation failures stay absent:
sum(increase(prometheus_rule_evaluation_failures_total[15m]))
```

In Alertmanager (`/-/status`, via `https://alertmanager.infra.rwx.im`) confirm
the inhibition rule has `sourceMatchers`/`targetMatchers` populated (Alertmanager
CLI config expands `sourceMatch` into `source_matchers`), and in `prometheus`
confirm config `global.external_labels` is unchanged and `external_url` points
at `https://prometheus.infra.rwx.im/`.
