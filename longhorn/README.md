# Longhorn

Wrapper Helm chart for Longhorn storage in namespace `longhorn-system` (Argo CD
`longhorn` Application, default automated sync).

## Metrics scraping and NetworkPolicies

`longhorn.metrics.serviceMonitor.enabled: true` creates the upstream
`longhorn-prometheus-servicemonitor` labeled `metrics.uplink.io/monitor: prometheus`
so the cluster Prometheus scrapes `job="longhorn-backend"` on TCP 9500
(`/metrics`). Metrics feed `Longhorn / Overview` in Grafana (UID `2BCgsldGz`) and
the `LonghornTargetDown` baseline alert in `monitoring/prometheus/rules/`.

### Longhorn 1.13 `restrictInternalTraffic` and `metricsScrapeSources`

In Longhorn 1.13, internal `NetworkPolicy` manifests under
`chart/templates/network-policies/` (for example `longhorn-manager`) are gated on
`networkPolicies.restrictInternalTraffic`, which defaults to `true` — **not**
`networkPolicies.enabled` (`false`). As a result, those NetworkPolicies exist in
the cluster even with `networkPolicies.enabled: false`.

`NetworkPolicy/longhorn-manager` allows ingress to TCP 9500 only from Longhorn
component peers plus `networkPolicies.metricsScrapeSources` (default `[]`).
TCP 9500 also serves the Longhorn Manager REST API, so Cilium drops external
scrapes to port 9500 by default. Kubelet liveness/readiness probes from node
networking keep succeeding (`Ready` pods, no restarts), which can hide the
problem while Prometheus shows `up{job="longhorn-backend"} == 0` with
`context deadline exceeded` at `scrape_timeout` (10s).

`longhorn/values.yaml` sets `networkPolicies.metricsScrapeSources` to allow only
Prometheus pods in namespace `monitoring` (matching both `namespaceSelector`
`kubernetes.io/metadata.name: monitoring` and `podSelector`
`app.kubernetes.io/name: prometheus`, `app.kubernetes.io/instance: prometheus` in
one peer entry) to TCP 9500. Keep both selectors in a single `from` element —
separate list items would OR them together and allow all pods in `monitoring`.

After any Longhorn upgrade, verify scrape health in Grafana Explore:

```promql
up{job="longhorn-backend"}                        # expect all targets == 1
kube_networkpolicy_spec_ingress_rules{exported_namespace="longhorn-system", networkpolicy="longhorn-manager"}
```
