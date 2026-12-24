# Shared e2e inputs

Per-application e2e metadata lives next to each chart or source directory in
`<source.path>/tests/e2e.yaml`, keyed by Application name under
`applications:`. An entry opts the Application into the Astrarium e2e suite;
`probe: true` opts it into the shared probe contract. Applications sharing a
source path share one file: `vector/tests/e2e.yaml` contains both
`vector-agent` and `vector-aggregator`. Files whose source directory has no
active Application in `apps/values.yaml` (such as the dormant
`zigbee2mqtt/tests/e2e.yaml`) are ignored until the Application is restored.
`[catalog].e2e_file = "tests/e2e.yaml"` sets this lookup path in
`astrarium.toml`, and `e2e/schema.json` is the generated Draft 7 schema for
these files. A legacy central `[catalog].e2e` metadata file remains supported
for other suites.

This directory holds only cluster-wide shared inputs:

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
- `schema.json` is the generated schema for chart-local `tests/e2e.yaml`
  metadata (kept fresh by the `e2e_schema` integration test).

Suite layout, probe conventions and upgrade-test contracts are documented in
[`astrarium/README.md`](../astrarium/README.md), [`AGENTS.md`](../AGENTS.md)
and [`hack/ci/README.md`](../hack/ci/README.md).
