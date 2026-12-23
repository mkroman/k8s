# Shared e2e inputs

Per-app e2e metadata lives inline under `e2e:` in the repository-root
`apps/values.yaml` (prerequisites, resources, Prometheus targets, timeouts,
cold-image settings, upgrade tests and `probe` opt-in flags). This directory
holds only inputs shared by the suite:

- `kind.yaml` is the kind cluster layout, including the kubeadm and containerd
  patches. Every node pins its `kindest/node` image explicitly with Renovate
  annotations.
- `values-common.yaml` holds shared Helm values such as the `global.e2e` probe
  image and timeout defaults used by the probe regression contracts; the
  catalog adapter merges it into every app.
- `argocd/` is the headless Argo CD Kustomize overlay. The application
  controller and repo server run, while the API server, UI, DEX, notifications
  and ApplicationSet controllers remain disabled (scaled to zero) until an
  ApplicationSet-based app/test joins e2e.

Suite layout, probe conventions and upgrade-test contracts are documented in
[`astrarium/README.md`](../astrarium/README.md), [`AGENTS.md`](../AGENTS.md)
and [`hack/ci/README.md`](../hack/ci/README.md).
