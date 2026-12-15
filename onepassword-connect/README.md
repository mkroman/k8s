# 1Password Connect

Deploys the [1Password Connect](https://www.1password.dev/connect) server and
the [1Password Kubernetes Operator](https://www.1password.dev/k8s/operator) as
a thin wrapper around the official [`connect`](https://github.com/1Password/connect-helm-charts)
Helm chart (pinned to 2.4.3, Connect 1.8.4). The wrapper adds the hardening and
observability the upstream chart lacks and keeps cluster configuration in Git.

## Deployment model

The upstream chart is maintained and already ships hardened pod security
contexts, so this chart wraps it instead of forking it. It overrides upstream
values and adds the resources below, which the upstream chart does not render
in a form that matches this cluster (NetworkPolicy, labelled ServiceMonitor,
PrometheusRule, least-privilege RBAC, hardened default ServiceAccount).

| Resource | Purpose |
| --- | --- |
| `Deployment/onepassword-connect` | `connect-api` (:8080) and `connect-sync` (:8081), shared `emptyDir` cache |
| `Deployment/onepassword-connect-operator` | Watches `OnePasswordItem` resources and materializes Secrets |
| `Service/onepassword-connect` | ClusterIP API endpoint (`onepassword-connect:8080`) |
| `onepassworditems.onepassword.com` CRD | Upstream `crds/` directory, applied by Argo CD |
| `NetworkPolicy` | Connect: in-namespace + `monitoring` to the API, DNS/443 egress. Operator: DNS, Connect, 443, API server |
| `ServiceMonitor` / `PrometheusRule` | `/metrics` scraping and alerts, labelled for the cluster Prometheus |
| `ServiceAccount/default` | `automountServiceAccountToken: false` for the Connect pods |
| `ClusterRole` | Least-privilege replacement for the upstream Operator role |

The Operator's ClusterRole is a deliberate reduction of the upstream role.
The upstream template grants cluster-wide CRUD on pods, services, endpoints,
PVCs, configmaps, namespaces, daemonsets, replicasets, statefulsets,
servicemonitors and `onepassword.com/*`; the Operator source only uses:

| Resource | Verbs | Reason |
| --- | --- | --- |
| `onepassworditems`, `onepassworditems/status` | get, list, watch, update, patch | reconciler, finalizers, status |
| `secrets` | get, list, watch, create, update, patch, delete | materialize items, poll, clean up |
| `deployments` | get, list, watch, update | annotation reconciler and rollout restart |
| `namespaces` | get, list, watch | `auto-restart` annotation lookup |
| `events` | create, patch | event recorder |

Connect pods keep their upstream security contexts and run under the
`restricted` Pod Security Standard; the Operator keeps its own ServiceAccount
token because it calls the Kubernetes API.

### Upstream values nesting

The upstream chart is also named `connect`, so Helm nests its values under the
dependency key of the same name: `connect.connect` is the upstream Connect
server section and `connect.operator` is its Operator section. For example:

```yaml
connect:
  connect:
    replicas: 2
  operator:
    watchNamespace:
      - onepassword-connect
```

## Prerequisites

Two Secrets must exist in the `onepassword-connect` namespace before the first
sync. Commit them as SealedSecrets; the chart never renders or accepts
plaintext credentials.

| Secret | Key | Source |
| --- | --- | --- |
| `op-credentials` | `1password-credentials.json` | `1password-credentials.json` from the Connect server wizard |
| `onepassword-token` | `token` | Connect access token for the Operator (`op connect token create`) |

Create and seal them (requires `op`, `kubeseal` and cluster access):

```bash
# Connect server credentials file.
kubectl create secret generic op-credentials \
  --namespace onepassword-connect \
  --from-file=1password-credentials.json=./1password-credentials.json \
  --dry-run=client -o yaml |
  kubeseal --controller-namespace kube-system --controller-name sealed-secrets-controller \
    --format yaml > onepassword-connect/templates/sealedsecret.op-credentials.yaml

# Operator token. Scope it to a dedicated vault, not to everything the server
# can read: any workload that can create a OnePasswordItem can materialize any
# item this token can read.
kubectl create secret generic onepassword-token \
  --namespace onepassword-connect \
  --from-literal=token="$(op connect token create op-k8s-operator --server SERVER --vault VAULT)" \
  --dry-run=client -o yaml |
  kubeseal --controller-namespace kube-system --controller-name sealed-secrets-controller \
    --format yaml > onepassword-connect/templates/sealedsecret.onepassword-token.yaml
```

`kubeseal` uses strict scope by default, so the name and namespace in each
SealedSecret must match the values above. Until the Secrets exist the Deployments
are applied but their pods stay in `ContainerCreating`/
`CreateContainerConfigError`; the `OnePasswordConnectPodWaiting` alert fires
after five minutes.

To use a service account token instead of a Connect token, set
`connect.operator.authMethod: service-account` and provide
`onepassword-service-account-token` (`token` key).

## Using the Operator

```yaml
apiVersion: onepassword.com/v1
kind: OnePasswordItem
metadata:
  name: my-app-secrets
  namespace: my-app
spec:
  itemPath: "vaults/kubernetes/items/my-app"
```

The Operator creates a Secret named after the resource with one key per item
field. Set `operator.autoRestart` (or the `operator.1password.io/auto-restart`
annotation on a namespace, Deployment or Secret) to rollout-restart workloads
that consume updated Secrets. `connect.operator.watchNamespace: []` watches all
namespaces; restricting it is the main way to bound which workloads can
materialize items, at the cost of per-namespace RoleBindings that the Argo CD
project must allow.

## Security notes

- Connect pods run as UID/GID 999 with a read-only root filesystem, all
  capabilities dropped, `RuntimeDefault` seccomp and no Kubernetes API token
  (the namespace `default` ServiceAccount does not mount one).
- The Operator runs as UID/GID 65532 with the same container hardening; its
  ServiceAccount token is required and bound to the least-privilege role above.
- The Connect API stays a `ClusterIP` and is reachable only from the release
  namespace and `networkPolicy.ingress.apiFromNamespaces` (default:
  `monitoring`). `/metrics` and `/health` are unauthenticated; keep the ingress
  list minimal.
- Credentials and tokens live only in SealedSecrets. The chart rejects
  `connect.connect.credentials`, `connect.connect.credentials_base64`,
  `connect.operator.token.value` and
  `connect.operator.serviceAccountToken.value`.
- Egress is DNS, TCP 443 (1Password.com), and for the Operator TCP 6443 to the
  Kubernetes API server. `*.1password.com`, `*.1passwordservices.com` and
  `*.1passwordusercontent.com` must resolve and be reachable.
- Images are pinned by tag (Renovate). The repo deliberately does not pin
  digests in Helm values: one `connect.connect.version` drives both Connect
  images, so a digest for one would break the other.

## Renovate

- The pinned chart is tracked by the `helmv3` manager (`Chart.yaml` +
  `Chart.lock`).
- `connect.connect.version` and `connect.operator.version` carry
  `# renovate: datasource=docker` annotations so a new image can land before
  1Password cuts a chart release; the images use Renovate's default versioning.
- A `packageRule` groups the chart and both images into one
  `1password-connect` PR and applies `minimumReleaseAge: 3 days`, because
  merging to `main` deploys immediately via Argo CD.
- The Connect images inherit Chainguard's `glibc-dynamic` base-image
  `org.opencontainers.image.source` and `.url` labels, so Renovate's `docker`
  datasource would otherwise link updates to that base image. Another
  `packageRule` overrides `sourceUrl` and `changelogUrl` with the upstream
  [1Password/connect](https://github.com/1Password/connect) repository and its
  [CHANGELOG](https://github.com/1Password/connect/blob/main/CHANGELOG.md),
  and overrides the PR table's Package column to use those links.
- Digest pinning is disabled for this chart's values file (see above).

## Observability

The ServiceMonitor scrapes `connect-api` (`/metrics`) and sets
`jobLabel: app.kubernetes.io/instance`, so targets carry
`job="onepassword-connect"`. Alerts: no scrape target, no available replicas,
pod not ready, container restarts, Operator not ready, and pods stuck waiting
for configuration or an image.

Connect logs every probe request at info level: `/health` every 10 seconds and
`/heartbeat` every 30 seconds, two lines each. Both containers run with
`OP_LOG_LEVEL=warn` (`connect.connect.api.logLevel` and
`connect.connect.sync.logLevel`) so the request logs do not flood the log
store; warnings and errors are still emitted. Set either back to `info` when
debugging, and use `/v1/apiactivity` on the Connect API for the request audit
trail rather than stdout.

## Upgrade and rollback

1. Read the upstream [CHANGELOG](https://github.com/1Password/connect/blob/main/CHANGELOG.md)
   for breaking changes (1.8.x are security releases).
2. Bump `connect.connect.version` and/or `connect.operator.version` (Renovate
   proposes both with the chart), render, and validate.
3. Let Argo CD sync and watch `kubectl -n onepassword-connect rollout status`
   and the container logs; rollout history keeps the previous ReplicaSet.

Connect's data volume is a cache. A restart re-syncs from 1Password.com; there
is nothing to back up. Rotating the Operator token means creating a new token,
updating the Secret and restarting the Operator Deployment (the token is a
`secretKeyRef` environment variable). The credentials file cannot be rotated in
place: create a new Connect server and replace the `op-credentials` Secret.

### Deleting the Application

The Application keeps the repository's default foreground finalizer, so
deleting it also deletes the `onepassworditems.onepassword.com` CRD. Every
`OnePasswordItem` carries the Operator's finalizer; if the CRD begins deleting
before the Operator has processed those finalizers, the items and the CRD stay
in `Terminating`. Delete the `OnePasswordItem` resources while the Operator is
still running (it removes their Secrets and the finalizers), then remove the
Application. To keep the CRD and its resources on deletion instead, set
`useDefaultFinalizers: false` on the Application in `apps/values.yaml`, as the
`postgres` entry does.

## Validation

```bash
helm dependency update onepassword-connect
helm lint onepassword-connect --with-subcharts
helm template onepassword-connect onepassword-connect --namespace onepassword-connect \
  --include-crds > /tmp/onepassword-connect.yaml
kubeconform -strict -ignore-missing-schemas -summary /tmp/onepassword-connect.yaml
./hack/ci/validate-helm.sh onepassword-connect
./hack/ci/validate-chart-cases.sh
```

The negative chart cases cover plaintext credentials and `MANAGE_CONNECT`.
There is no Astrarium e2e entry: Connect cannot become healthy without a real
credentials file and a reachable 1Password account.

## Known gaps

- Upstream Deployments have no `revisionHistoryLimit`, explicit
  `terminationGracePeriodSeconds`, or spread constraints; a wrapper cannot add
  them.
- The Operator's metrics endpoint is not scraped. `--metrics-secure=true` needs
  `TokenReview`/`SubjectAccessReview` permissions that upstream does not grant,
  and the chart does not expose the port.
- `connect.connect.version` drives both Connect images; they are released
  together, but independent pinning would need a fork.
- `watchNamespace: []` (all namespaces) trusts every namespace's
  `OnePasswordItem` authors within the Operator token's vault scope.
- The chart does not create an Ingress or Gateway. Add one (and TLS via
  `connect.connect.tls`) when external clients need the API.

## Sources

- [1Password Helm charts](https://www.1password.dev/k8s/helm) and
  [chart configuration](https://www.1password.dev/k8s/helm-config)
- [Kubernetes Operator](https://www.1password.dev/k8s/operator)
- [Connect server configuration](https://www.1password.dev/connect/server-configuration)
  and [security model](https://www.1password.dev/connect/security)
- [Connect API reference](https://www.1password.dev/connect/api-reference)
  (`/health`, `/heartbeat`, `/metrics`)
- [1Password ports and domains](https://support.1password.com/ports-domains/)
- [connect-helm-charts](https://github.com/1Password/connect-helm-charts) (MIT)
  and [onepassword-operator](https://github.com/1Password/onepassword-operator)
- [Connect CHANGELOG](https://github.com/1Password/connect/blob/main/CHANGELOG.md)
