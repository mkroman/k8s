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
`astrarium.toml`, and `e2e/schema.json` is the generated JSON Schema 2020-12
schema for these files (via `SchemaSettings::draft2020_12()`). Each
`tests/e2e.yaml` begins with a relative
`# yaml-language-server: $schema=.../e2e/schema.json` editor magic comment whose
relative path escapes one directory per nesting level to the repository-root
schema (`../../e2e/schema.json` for top-level charts,
`../../../e2e/schema.json` under `monitoring/cluster-exporters`).
`apps/values.yaml` starts with
`# yaml-language-server: $schema=./values.schema.json`. The schema is strict:
every structural object sets
`additionalProperties: false`, and the Rust loader rejects unknown top-level,
app or nested fields (including in dormant files when parsed). Every
`extra_manifests` entry is retained metadata (not consumed at runtime) and is
validated at catalog load as a clean, non-empty repository-relative path
without `.`/`..` components. A legacy central `[catalog].e2e` metadata file
remains supported for other suites.

Kustomize Applications render `<source.path>/overlays/kind` when that overlay
is present. Their e2e probes run as Jobs with Argo CD hook annotations
(`argocd.argoproj.io/hook: PostSync` and
`argocd.argoproj.io/hook-delete-policy: BeforeHookCreation,HookSucceeded`)
and Job-level `app.kubernetes.io/component: e2e-probe` and
`e2e.uplink.io/app: <name>` labels; Helm probes use the corresponding Helm
hook annotations. The generic `upgrade` test is Helm-only: a Kustomize
Application with an `upgrade` block is rejected by the catalog adapter.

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
