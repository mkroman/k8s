# mk's k8s cluster

GitOps repository for a home-lab Kubernetes cluster managed by Argo CD.

## Structure

### [`argo-cd/overlays/production`](argo-cd/overlays/production/)

Kustomize overlay that deploys Argo CD itself plus a single `Application`
(`apps`) that bootstraps everything else.

### [`apps/`](apps/)

Helm chart that renders `AppProject`, `Application` and `ApplicationSet`
resources. This is the [app of apps][cluster-bootstrapping] pattern — all
local workload Argo CD Applications are defined here. Charts deployed as
multiple instances are declared as `applicationSets` entries, with one
element per Application.

### [`astrarium/`](astrarium/)

Astrarium, the Rust end-to-end test orchestrator for this GitOps repository.
It creates namespaces, AppProjects and Applications directly, renders Helm and
Kustomize sources into a local chart repository, and can emit OpenTelemetry
traces to Jaeger or an OTLP JSON trace file. The suite is declared in
[`astrarium.toml`](astrarium.toml), which
uses Astrarium's typed catalog adapter to import the e2e subset of
[`apps/values.yaml`](apps/values.yaml) selected by chart-local `tests/e2e.yaml`
metadata; the workspace, RFDs and CI/release workflows live in
[`astrarium/`](astrarium/) and
[`.github/workflows/astrarium-*.yaml`](.github/workflows/). Shared e2e inputs
live in [`e2e/`](e2e/) (kind config, shared values and the headless Argo CD
overlay), not a separate shell harness.

[cluster-bootstrapping]: https://argo-cd.readthedocs.io/en/stable/operator-manual/cluster-bootstrapping/

### [`docs/`](docs/)

Cross-application observability documentation: the Traefik access-log
pipeline, Quickwit schema, Vector normalization and buffering, and Grafana
dashboards and alert rules. Start with [`docs/README.md`](docs/README.md).

## Applications

| App                         | Path                                            | Status |
|-----------------------------|-------------------------------------------------|--------|
| agentgateway                | [`agentgateway`](agentgateway/)                  | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=agentgateway)](https://argo-cd.infra.rwx.im/applications/agentgateway) |
| cert-manager                | [`cert-manager`](cert-manager/)                  | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=cert-manager)](https://argo-cd.infra.rwx.im/applications/cert-manager) |
| chadgpt                     | [`chadgpt`](chadgpt/)                           | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=chadgpt)](https://argo-cd.infra.rwx.im/applications/chadgpt) |
| chadgpt-gork                | [`chadgpt`](chadgpt/)                           | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=chadgpt-gork)](https://argo-cd.infra.rwx.im/applications/chadgpt-gork) |
| chadgpt-magistr             | [`chadgpt`](chadgpt/)                           | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=chadgpt-magistr)](https://argo-cd.infra.rwx.im/applications/chadgpt-magistr) |
| cloudnative-pg              | [`cloudnative-pg`](cloudnative-pg/)              | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=cloudnative-pg)](https://argo-cd.infra.rwx.im/applications/cloudnative-pg) |
| cluster-exporters           | [`monitoring/cluster-exporters`](monitoring/cluster-exporters/) | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=cluster-exporters)](https://argo-cd.infra.rwx.im/applications/cluster-exporters) |
| gateway-api                 | [`gateway-api`](gateway-api/)                    | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=gateway-api)](https://argo-cd.infra.rwx.im/applications/gateway-api) |
| grafana                     | [`grafana`](grafana/)                           | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=grafana)](https://argo-cd.infra.rwx.im/applications/grafana) |
| immich                      | [`immich`](immich/)                             | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=immich)](https://argo-cd.infra.rwx.im/applications/immich) |
| longhorn                    | [`longhorn`](longhorn/)                         | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=longhorn)](https://argo-cd.infra.rwx.im/applications/longhorn) |
| magistr                     | [`magistr`](magistr/)                           | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=magistr)](https://argo-cd.infra.rwx.im/applications/magistr) |
| monitoring                  | [`monitoring`](monitoring/)                     | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=monitoring)](https://argo-cd.infra.rwx.im/applications/monitoring) |
| mosquitto                   | [`mosquitto`](mosquitto/)                       | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=mosquitto)](https://argo-cd.infra.rwx.im/applications/mosquitto) |
| mqtt2prometheus             | [`mqtt2prometheus`](mqtt2prometheus/)            | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=mqtt2prometheus)](https://argo-cd.infra.rwx.im/applications/mqtt2prometheus) |
| mqtt2prometheus-mqtt-topic  | [`mqtt2prometheus`](mqtt2prometheus/)            | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=mqtt2prometheus-mqtt-topic)](https://argo-cd.infra.rwx.im/applications/mqtt2prometheus-mqtt-topic) |
| mumble                      | [`mumble`](mumble/)                             | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=mumble)](https://argo-cd.infra.rwx.im/applications/mumble) |
| nats                        | [`nats`](nats/)                                 | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=nats)](https://argo-cd.infra.rwx.im/applications/nats) |
| node-feature-discovery      | [`node-feature-discovery`](node-feature-discovery/) | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=node-feature-discovery)](https://argo-cd.infra.rwx.im/applications/node-feature-discovery) |
| open-webui                  | [`open-webui`](open-webui/)                      | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=open-webui)](https://argo-cd.infra.rwx.im/applications/open-webui) |
| onepassword-connect         | [`onepassword-connect`](onepassword-connect/)    | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=onepassword-connect)](https://argo-cd.infra.rwx.im/applications/onepassword-connect) |
| postgres                    | [`postgres`](postgres/)                         | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=postgres)](https://argo-cd.infra.rwx.im/applications/postgres) |
| prometheus-operator         | [`prometheus-operator/base`](prometheus-operator/base/) | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=prometheus-operator)](https://argo-cd.infra.rwx.im/applications/prometheus-operator) |
| quickwit                    | [`quickwit`](quickwit/)                         | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=quickwit)](https://argo-cd.infra.rwx.im/applications/quickwit) |
| redis                       | [`redis`](redis/)                               | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=redis)](https://argo-cd.infra.rwx.im/applications/redis) |
| renovate                    | [`renovate`](renovate/)                         | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=renovate)](https://argo-cd.infra.rwx.im/applications/renovate) |
| sealed-secrets              | [`sealed-secrets`](sealed-secrets/)              | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=sealed-secrets)](https://argo-cd.infra.rwx.im/applications/sealed-secrets) |
| ser2net                     | [`ser2net`](ser2net/)                           | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=ser2net)](https://argo-cd.infra.rwx.im/applications/ser2net) |
| spegel                      | [`spegel`](spegel/)                              | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=spegel)](https://argo-cd.infra.rwx.im/applications/spegel) |
| stalwart                    | [`stalwart`](stalwart/)                          | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=stalwart)](https://argo-cd.infra.rwx.im/applications/stalwart) |
| traefik                     | [`traefik`](traefik/)                           | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=traefik)](https://argo-cd.infra.rwx.im/applications/traefik) |
| vector-agent                | [`vector`](vector/)                             | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=vector-agent)](https://argo-cd.infra.rwx.im/applications/vector-agent) |
| vector-aggregator           | [`vector`](vector/)                             | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=vector-aggregator)](https://argo-cd.infra.rwx.im/applications/vector-aggregator) |
| zeta                        | [`zeta`](zeta/)                                 | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=zeta)](https://argo-cd.infra.rwx.im/applications/zeta) |
| zeta-magistr                | [`zeta`](zeta/)                                 | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=zeta-magistr)](https://argo-cd.infra.rwx.im/applications/zeta-magistr) |
| zigbee2mqtt                 | [`zigbee2mqtt`](zigbee2mqtt/)                   | [![App Status](https://argo-cd.infra.rwx.im/api/badge?name=zigbee2mqtt)](https://argo-cd.infra.rwx.im/applications/zigbee2mqtt) |

Container images built from this repository are documented in
[`images/README.md`](images/README.md).

## Prerequisites

- Kubernetes (deployed via [Kubespray])
- [Sealed Secrets](https://github.com/bitnami-labs/sealed-secrets) controller in-cluster
- 1Password CLI (`op`) and `kubeseal` for encrypting secrets

[Kubespray]: https://kubespray.io/
