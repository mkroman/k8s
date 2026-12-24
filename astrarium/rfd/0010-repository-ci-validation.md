---
authors: ["mkroman <173308+mkroman@users.noreply.github.com>"]
state: discussion
discussion: "https://github.com/mkroman/k8s/pull/763"
labels: [software, ci, testing]
---

# RFD 0010: Repository CI validation

## Summary

Replace `hack/ci/*.sh` and Python validation with `repo-check`, an unpublished
Rust crate in the Astrarium workspace. A shared full-catalogue values model
covers all 34 catalogue entries (27 applications, 7 ApplicationSet elements) and
every chart-supported field; each catalogue entry and repository
chart/Kustomization profile renders once with isolated Helm state, runs native
tools (`helm`, `kustomize`, `kubeconform`, `promtool`, `vector`, `yamllint`),
and applies typed cross-resource policies. Layer 1 (`repo-check check`) is
offline; Layer 2 (`repo-check dry-run`) is a required kind-backed server-side
dry-run using `ApplyOptions::dry_run()`; Layer 3 is Astrarium's pod-booting e2e.

Astrarium's 17-entry e2e suite is selected from the 34 catalogue entries by
per-application `<source.path>/tests/e2e.yaml` files; `apps/values.yaml` remains
production-only. Shared e2e inputs move from `hack/` to `e2e/`, only the heavy
pod matrix is change-gated, and Layers 1/2 cover all catalogue entries and
repository charts/Kustomizations on every PR without `paths:` filters.

## Motivation

Validation has three implementations of the same catalogue: the `apps` Helm
chart; `hack/ci` shell/Python scripts re-reading it with `yq`/`jq`
(`validate-helm.sh`, `validate-e2e-contract.sh`, `validate-ci-images.sh`,
`test-vector-config.py`); and Astrarium's typed `[catalog]` adapter. They differ:
the adapter rejects wildcard namespaces and falls back to the project's first
destination, while the chart defaults a missing destination to the app name.
Its private types omit chart-wide keys (`repository`, `argocdNamespace`,
`argoCDApplication`, `spec`) and chart-supported fields (`finalizers`, retry
blocks, project pass-through fields, ApplicationSet source options), so they
cannot drive `apps/values.schema.json`; it also converts only the 17 e2e
entries, not the 34-entry catalogue. The scripts leak state and repeat work:
`validate-helm.sh`/`validate-chart-cases.sh` register `ci-N`/`case-N` repos in
ambient Helm config, the Vector workflow registers repos in `~/.config/helm`,
and `mise.toml` locks Helm tasks because that config is shared. Each script
copies charts and reruns `helm dependency build`; chart, contract, image and
Vector checks render the same charts again.

Static guarantees are weaker than documented:

- `kubeconform` always uses `-strict -ignore-missing-schemas`; no CR schemas
  ship, so `Application`, `AppProject`, `Certificate`, `ServiceMonitor`,
  `PrometheusRule` and `SealedSecret` bypass validation.
- `test-vector-config.py` substring-matches raw Helm template text (for example
  `.Values.grafana` and a count of `orgId: {{ $orgId }}`);
  `validate-dashboards.py` regex-parses
  `grafana/templates/configmap.datasources.yaml` line by line.
- `promtool` never runs offline; PrometheusRules and the alert annotation
  contract in `monitoring/prometheus/rules/README.md` are unchecked.
- `validate-e2e-contract.sh` visits 17 e2e entries but matches only six e2e
  application entries (five chart directories: `grafana`, `magistr`, `spegel`,
  `stalwart`, `vector`; `vector-agent`/`vector-aggregator` share `vector`;
  disabled `zigbee2mqtt` is not visited). It skips Kustomize apps such as
  `mosquitto`'s probe Job, passes vacuously when a chart declaring `e2e` renders
  no probe, and checks only `containers[0]`.
- Documented contracts are mostly review rules: probe RBAC not hooks, no
  `spec.selector`, BusyBox script rules, declared destination namespaces (`rwx`
  is hardcoded in `apps/templates/namespaces.yaml`), and `values.schema.json` on
  new charts (`apps` has none). AGENTS.md says CI server-side validation catches
  hand-written selectors, but `ApplyOptions::dry_run()` is implemented and
  tested with no production caller; `[render].dry_run` only runs local
  `helm template`. AppProject allowlists are not checked against rendered kinds,
  `validate-app-of-apps.sh` checks only `Application/apps`, and Layer 3 e2e
  covers only the 17-entry suite.
- Static jobs do not render unreferenced `values-kind.yaml` files:
  `validate-helm.sh` renders defaults plus only files referenced by
  `apps/values.yaml`; kind profiles render only in the e2e contract check (six
  e2e entries, five chart directories), chart cases and Vector checks.

Tooling is not hermetic: root `.yamllint.yaml` and `hack/ci/yamllint.yaml` are
two configs; `kubectl` and `yamllint` are installed outside mise
(`azure/setup-kubectl`, `pipx` with workflow env versions, manual local steps);
`validate-kustomize.sh` uses `kubectl kustomize` although mise pins `kustomize`;
and local `mise run validate:vendored` runs `cargo run ... revendor` while CI
uses the newest attested release, so PR checks may not test the PR's code.

## Goals and non-goals

Goals: one full-catalogue model/reader/render shared with Astrarium; one render
per catalogue/repository profile with isolated Helm state; coverage of all 34
catalogue entries, all 26 charts and all 24 Kustomizations; native tools plus
typed cross-resource policies; required Layer 2 dry-run via
`ApplyOptions::dry_run()`; hermetic mise-pinned tools, no bespoke repository
Python validators or PyYAML, and local/CI parity by building validators from
source; required checks on every PR without `paths:` filters.

Non-goals: replacing Astrarium's Layer 3 pod-booting e2e, probes, Argo CD waits
or upgrades; enabling ApplicationSet controllers without an e2e test; adding
external CLIs to Astrarium (still `helm`, `kustomize`, `kind`); making
`repo-check` a generic product or test DSL; replacing `revendor check`; changing
what `apps` renders; running controllers, webhooks, workloads or probes in the
dry-run cluster.

## Relationship to other RFDs and open pull requests

- **RFD 0002 (G1, G8, N6).** G1 keeps generic crates free of repository policies
  and paths, so `repo-check` is top-level. G8 restricts Astrarium, not the
  validation binary. N6 keeps e2e in Astrarium.
- **RFD 0003 (manifest, catalog, selection).** Amends its repository catalog
  contract: this repository uses `[catalog].e2e_file = "tests/e2e.yaml"`
  relative to each application's `source.path` instead of the central
  `[catalog].e2e = "hack/e2e/apps.yaml"`; the legacy central `e2e` file remains
  supported for other repositories and is mutually exclusive with `e2e_file`.
  `[catalog]` gains `[[catalog.helm_repositories]]` and
  `[catalog.defaults.upgrade]`; kind/Argo CD/values inputs move to `e2e/` while
  shared defaults remain central; the full-catalogue chart-values model is
  separated from e2e suite filtering by per-app files. Selection is updated so
  edits to `<app>/tests/e2e.yaml` inside `source.path` select the owning app(s)
  by path without treating `apps/values.yaml` as changed. RFD 0003 gets a
  focused amendment or forward link, never a silent rewrite.
- **RFD 0004 (rendering and Argo CD).** RFD 0004 planned an in-run
  pre-Application server-side dry-run gate; it is still not wired into
  `astrarium-runtime` (runtime applies Namespaces/AppProjects/Applications with
  `ApplyOptions::default()`, and `[render].dry_run` controls only local
  `helm template`). Layer 2 complements, and does not replace, that gate: both
  use `ApplyOptions::dry_run()` and shared helpers. Layer 2 validates renders
  pre-merge; the in-run Layer 3 gate remains planned for per-run CRD
  availability/admission after prerequisites sync, with a forward link/amendment
  to RFD 0004 when the helper lands.
- **RFD 0005 (cluster, registry, telemetry).** Owns kind config, registry
  mirrors, host image pulls and Jaeger/telemetry. This RFD moves kind/Argo CD
  inputs to `e2e/`, pins explicit node images, moves host image preflight/pull
  into Astrarium via `reqwest`/`bollard`, and uses `--no-telemetry --trace-file`
  in CI without Jaeger. RFD 0005 gets forward links/amendments; published
  history is not rewritten.
- **RFD 0006 (CI, release, caching).** Required PR validation builds `repo-check`
  and `revendor` from source; `rust-release.yaml` builds with `--package
  "${PROJECT}"` so `repo-check` is never released. Layer 3 still uses a release
  binary for app-only changes.
- **RFD 0007 (testing/structure).** `repo-check` follows workspace rules
  (`publish = false`, `foo.rs` + `foo/`, lints, fakes, CI-only cluster tests) and
  completes the shell validation migration and `hack/e2e` cleanup.
- **RFD 0009 (GitHub Actions naming).** New/changed jobs follow its naming
  rules; cutover sequences ruleset changes around required checks.
- **Open PR directions #705 (gating static validation on relevant changes),
  #706 (semantic catalog selection), #707 (repository change scopes).**
  Compatible and independent; `repo-check` can emit per-entry results for those
  scopes. Layers 1/2 cover all catalogue entries, charts and Kustomizations every
  PR, so required checks will not use `paths:` filters; gating remains
  appropriate for heavy Layer 3 pod-booting e2e.

## Guide-level explanation

| Layer | Mechanism | Scope | CI |
| --- | --- | --- | --- |
| **Layer 1** | `repo-check check` | Offline: all 34 catalogue entries, 26 chart directories, 24 Kustomizations, native tools, typed policies, schema validation | Required every PR |
| **Layer 2** | `repo-check dry-run` | Kind API server: CRDs and PSS Namespaces applied for real; SSA dry-run of every Layer 1 render | Required every PR |
| **Layer 3** | `astrarium run` / `upgrade` | Pod-booting Argo CD sync, probes, cold-image and upgrade tests for the 17-entry e2e suite | Change-gated matrix |

```bash
repo-check check            # Layer 1, offline, no cluster
repo-check dry-run          # Layer 2, kind-backed server-side dry-run
repo-check schema --check   # generated schema freshness
```

Layer 1 replaces `lint:yaml`, manifest `validate:*`, dashboard and Vector
checks. It renders all 34 catalogue entries (27 applications + 7 ApplicationSet
elements) and every repository chart/Kustomization in `prod`/`kind` profiles
(and `upgrade-from` where declared) once, runs native tools and typed policies,
and needs no cluster, `yq` or `jq`. No bespoke repository Python validators or
PyYAML are needed; `yamllint` is installed by mise via its PyPI backend (using
mise-managed Python/uv) and invoked as a native tool. Layer 2 reuses Layer 1
renders, creates disposable kind cluster `astrarium-check`, applies CRDs and
namespaces, and server-side dry-runs every rendered output including `apps` and
`argo-cd/overlays/production`. It needs no workload images or secrets, so fork
PR checks can run it.

The shared full-catalogue model drives Astrarium, `repo-check` and schema
generation; `apps/values.yaml` stays production-only (no `e2e` fields) and
`apps/values.schema.json` contains only chart values fields. Layers 1/2
validate all 34 entries, all 26 charts (including undeployed charts) and all 24
Kustomizations. E2e metadata is chart-local at `<source.path>/tests/e2e.yaml`,
a top-level `applications:` map keyed by Application name (uniform for
single-app and multi-instance charts: `vector-agent` and `vector-aggregator`
share `vector/tests/e2e.yaml`; ApplicationSet elements are keyed by
element/Application name, with no ApplicationSet-level inheritance). Presence of
a key opts the app into the 17-entry Layer 3 suite; a missing file or key opts
out; `probe: true` remains explicit. Dormant/disabled apps such as
`zigbee2mqtt` keep a valid dormant file ignored until re-enabled. The 17 current
e2e entries are all direct applications.

```toml
[catalog]
apps = "apps/values.yaml"
e2e_file = "tests/e2e.yaml" # relative to each application's source.path
common_values = "e2e/values-common.yaml"
```

```yaml
# vector/tests/e2e.yaml
applications:
  vector-agent:
    probe: true
    requires: [prometheus-operator, vector-aggregator]
  vector-aggregator:
    requires: [prometheus-operator]
```

Chart cases move beside their chart; structured `values` mappings serialize to
JSON and pass with `-f`, not `--set`:

```yaml
# stalwart/tests/cases.yaml
chart: stalwart
commonValues: true
render: [values-kind.yaml, values-prod.yaml]
mustFail:
  - {name: rocksdb-without-persistence, values: {persistence: {enabled: false}}, match: "persistence.enabled must be true"}
```

Vector/Prometheus contracts become colocated fixtures: `vector/tests/*.yaml` for
`vector test`/VRL cases and `promtool test rules` beside the rules; dashboards
are checked against the Grafana chart's rendered datasource ConfigMap.

Suite-wide inputs move to `e2e/`: `kind.yaml` (explicit Renovate-annotated
`kindest/node` image), `argocd/` (headless overlay; ApplicationSet controller
stays scaled to zero), `values-common.yaml` (`global.e2e` defaults), and
generated `schema.json`. Shared defaults (`[catalog.defaults.upgrade]`,
`[[catalog.helm_repositories]]`) stay central in `astrarium.toml` alongside
`[catalog]` with `apps`/`common_values`/`e2e_file`; the legacy central
`[catalog].e2e` file remains supported for other repositories and mutually
exclusive with `e2e_file`. `hack/e2e/apps.yaml` disappears and its metadata
moves to per-app `<source.path>/tests/e2e.yaml` files. Editing
`<app>/tests/e2e.yaml` is inside the app source path, so `astrarium plan`
selects the affected app(s) without treating `apps/values.yaml` as changed
(editing `vector/tests/e2e.yaml` selects both vector apps, as expected). `rwx`
moves from `apps/templates/namespaces.yaml` into `namespaces:` after a semantic
golden diff, not a byte diff.

## Reference-level explanation

### Crate placement and shared libraries

Add `astrarium/crates/repo-check/` as a binary crate with `publish = false`, at
the top of the workspace DAG. Repository paths/policies stay in `repo-check`;
generic mechanics go in lower crates:

- `astrarium-render`: reuse `HelmHome`, `RetryPolicy`, chart copy/metadata and
  `merged_values`; add raw `TemplateRenderer` (profiles without packaging).
- `astrarium-kube`: reuse `KubeClient`/`KubeApi`, discovery/apply,
  `ApplyOptions::dry_run()` and kind lifecycle; no `kubectl`.
- `astrarium-toolchain`: reuse command execution/timeouts/redaction; add a
  constructor for tool-less `CommandSpec { tool: None, .. }`. `Tool` stays
  `Helm | Kustomize | Kind`, keeping Astrarium's host surface.
- `astrarium-suite`: expose a public full-catalogue chart-values model and
  reader for all 34 entries and every chart-supported field (no test metadata),
  plus a separate `E2eFile` type/reader for `<source.path>/tests/e2e.yaml`,
  `[catalog].e2e_file` (legacy `[catalog].e2e` remains supported and mutually
  exclusive), `[[catalog.helm_repositories]]` and
  `[catalog.defaults.upgrade]`. Astrarium's adapter filters to opted-in e2e
  entries; `repo-check` uses both models for enumeration, rendering, policies
  and `schemars` generation of `apps/values.schema.json` and
  `e2e/schema.json`. No repository policy lives here.
- `rust-release.yaml`: build with
  `cargo build --locked --release --target "${TARGET}" --package "${PROJECT}"`
  so `repo-check` never enters release archives; workspace CI tests and builds
  all members.

### Render once per profile

`repo-check` loads the manifest and full catalogue once, resolving each
catalogue entry and repository target into profiles:

| Profile | Inputs |
| --- | --- |
| `prod` | Helm: chart defaults plus production `valueFiles`; Kustomize: `kustomize build <source.path>`. |
| `kind` | Helm: `common_values`, production `valueFiles`, then `<chart>/values-kind.yaml`; Kustomize: `kustomize build <source.path>/overlays/kind` when present, else `kustomize build <source.path>`. Helm-only values layers (`e2e/values-common.yaml`, production `valueFiles`, `<chart>/values-kind.yaml`) do not apply to Kustomize. |
| `upgrade-from` | Helm only: `kind` inputs plus `upgrade.from_values` baselines when declared; rejected for Kustomize. |
| repository charts | Every tracked `Chart.yaml` directory (26 today, including undeployed `kanidm`, `ser2net`, `zigbee2mqtt`, `apps` and wrapper charts) with defaults, referenced values and available kind values. |
| repository Kustomizations | Every tracked `kustomization.yaml` (24 today, including `argo-cd/base`, `argo-cd/overlays/production`, `e2e/argocd` formerly `hack/e2e/argocd`, and `monitoring/prometheus/rules`). |
| chart cases | `<chart>/tests/cases.yaml` `render` entries and `mustFail` cases. |
| e2e metadata | All `*/tests/e2e.yaml` files including dormant ones; per-app metadata, not a Helm values profile. |

All 34 entries are validated regardless of e2e membership; all 26 charts
(including undeployed and `apps`) and 24 Kustomizations are
linted/rendered/validated. Undeployed charts/Kustomizations need no catalogue
Application and are excluded only from application-level destination/project
policies and Layer 3. One temporary `HelmHome` per invocation caches repos;
repos register once and `helm dependency build` runs once per chart copy with
`RetryPolicy`, reused across profiles. Values merge through `astrarium-render`
as JSON `-f` files (no `--set`). Render namespace defaults to app destination
(or `[render].namespace`). `helm lint --strict` runs for normal charts; wrappers
with no `templates/` skip strict lint while still rendering/validating.
Kustomize builds use the mise-pinned CLI.

### Native tools, schema and typed policies

Layer 1 runs native tools: `helm lint`/render, `kustomize build`,
`kubeconform -strict` for available schemas (missing CR schemas are not a pass;
Layer 2 validates them), `yamllint` with one root `.yamllint.yaml` (templates,
charts and workflows excluded as today), `vector validate --no-environment
--deny-warnings` plus `vector test`/VRL fixtures in `vector/tests/`, and
`promtool check rules`/`promtool test rules` with colocated fixtures.

- **Complete schema model/dialect.** The public chart-values model covers every
  chart-supported field: top-level `repository`, `argocdNamespace`,
  `argoCDApplication`, `spec`, `projects`, `namespaces`, `applications` and
  `applicationSets`; project destinations, sourceRepos, cluster/namespace
  whitelist/blacklist entries (including optional `name`),
  `finalizers`/`useDefaultFinalizers` and pass-through fields
  (`orphanedResources`, `roles`, `syncWindows`,
  `permitOnlyProjectScopedClusters`, `sourceNamespaces`); application
  `finalizers`, `useDefaultFinalizers`, `useDefaultSyncPolicy`,
  `source`/`sources` fields, Helm values, `syncPolicy` (automated, syncOptions,
  retry limit/backoff) and annotations; ApplicationSet metadata, annotations,
  `preserveResourcesOnDeletion`, source (`repoURL`, `path`, `targetRevision`
  and non-`helm` pass-through fields; `helm.valueFiles` is generated solely from
  each element's required `valueFile`, and ApplicationSet-level `source.helm`
  is unsupported and rejected rather than passed through), elements (element
  `project` overrides the ApplicationSet `project`, `namespace` defaults to the
  element name, `valueFile` is required) and syncPolicy; and namespace labels.
  `apps/values.yaml` stays production-only with no `e2e` fields;
  `apps/values.schema.json` contains only chart values fields and uses
  **Draft-07** (`http://json-schema.org/draft-07/schema#`) because Helm
  validates chart schemas with Draft 7. Structural catalogue objects set
  `additionalProperties: false` (`deny_unknown_fields`); explicitly free-form
  Argo CD pass-through maps/subtrees and label/annotation maps allow extra
  properties. Ignored keys found while auditing `apps/values.yaml` are modeled
  or removed, not hidden by a permissive schema. Tests validate the real
  `apps/values.yaml`, include negative mutations (missing required key, bad
  type, unknown structural key), and verify regeneration freshness
  (`repo-check schema --check` plus Rust integration tests).
- **Chart-local e2e metadata.** `<source.path>/tests/e2e.yaml` is a top-level
  `applications:` map keyed by Application name, uniform for single-app and
  multi-instance charts: `vector-agent` and `vector-aggregator` share
  `vector/tests/e2e.yaml`, and ApplicationSet elements are keyed by
  element/Application name with no ApplicationSet-level inheritance. Presence of
  a key opts the app into the 17-entry Layer 3 suite; missing file/key means
  opt-out; `probe: true` remains explicit (probe policy is opt-in, so migration
  must add it to every probe-bearing entry: Helm `grafana`, `magistr`, `spegel`,
  `stalwart` and `vector-agent`, plus Kustomize `mosquitto`, six entries
  total). `vector-aggregator` stays an e2e entry without `probe: true`:
  `vector/tests/e2e.yaml` still contains both keys, only `vector-agent` opts
  into probe validation, and an aggregator probe requires adding an actual
  probe Job to the chart first. Dormant/disabled apps such as `zigbee2mqtt` keep
  a valid dormant file ignored until re-enabled. `E2eFile`/`E2eApp` also models
  retained compatible
  `extra_manifests` metadata in the strict schema, validated as
  repository-relative non-escaping paths; `agentgateway.extra_manifests`
  (`argo-cd/overlays/production/manifests/repository.cr-agentgateway-dev.yaml`)
  migrates to `agentgateway/tests/e2e.yaml`. Astrarium runtime currently
  retains/ignores `extra_manifests` with no behavior change; runtime
  consumption is deferred. `[catalog]` uses
  `e2e_file = "tests/e2e.yaml"` relative to each application's `source.path`;
  the legacy central `[catalog].e2e` file remains supported for other
  repositories and is mutually exclusive with `e2e_file`. Validation: file keys
  must match Applications whose `source.path` is that directory (orphan/typo
  keys fail); for unreferenced dormant directories, validate the schema only
  and ignore keys until re-enabled; `requires` targets must be opted-in;
  `from_values` resolve relative to the chart directory; `repo-check` validates
  all `*/tests/e2e.yaml` including dormant files (schema/keys for referenced
  dirs, schema-only for unreferenced dirs), and a test asserts the expected
  six-entry probe-bearing set above is opted in so no probe-bearing chart is
  silently left unchecked. `upgrade`/`upgrade.from_values` is Helm-only
  (Astrarium runtime rejects non-Helm upgrades and RFD 0004 packages Helm
  charts); Layer 1/e2e metadata validation rejects a Kustomize app containing
  an `upgrade` block until a Kustomize upgrade mechanism exists, with a negative
  test. `e2e/schema.json` is generated from the `E2eFile` Rust type in
  **Draft-07** (`http://json-schema.org/draft-07/schema#`) like
  `apps/values.schema.json`, with strict `additionalProperties: false`
  (`deny_unknown_fields`) on structural objects (`E2eFile`, `applications`
  entries, `E2eApp` fields; explicit map/pass-through fields such as labels,
  annotations, resources and extra paths may allow additional properties where
  intentionally open) so unknown metadata fields/typos fail, including
  schema-only validation of dormant unreferenced files. Freshness and
  negative-mutation tests cover unknown fields in active and dormant e2e files,
  missing required keys, bad types, orphan keys, `requires` targets outside the
  suite, and Kustomize `upgrade` blocks. Editing `<app>/tests/e2e.yaml` is
  inside the app source path, so `astrarium plan` selects the affected app(s) by
  path without treating `apps/values.yaml` as changed (editing
  `vector/tests/e2e.yaml` selects both vector apps, expected).
- **AppProject/namespace/exemption policy.** Every rendered object's group,
  kind and namespace is allowed by its AppProject whitelist/blacklist
  (including chart defaults). Every application/project destination namespace is
  declared in `namespaces:` with its production labels, a built-in pre-existing
  namespace (`kube-system`, used by `sealed-secrets` and the `cert-manager`
  project; never managed by `apps`), or rendered as a `Namespace` by the owning
  application (`cnpg-system`, rendered by `cloudnative-pg` manifests). The
  exemptions are a commented policy list, not a wildcard. Adding them to
  `namespaces:` would duplicate/claim ownership and change the rendered chart;
  `rwx` is not exempt and moves into `namespaces:` with identical metadata.
- **Root app-of-apps policy (replaces `validate-app-of-apps.sh`).** Render
  `argo-cd/overlays/production` and assert `Application/apps` has
  `ServerSideApply=true` and `ServerSideDiff=true`; render `apps` and assert
  `Application/argo-cd` has `ApplyOutOfSyncOnly=true`, `ServerSideApply=true`,
  `ClientSideApplyMigration=false` and `automated` `prune: false`,
  `selfHeal: true`.
- **Probe contract.** In the `kind` (e2e-enabled) profile, each entry with
  explicit `probe: true` must render at least one probe Job; `prod` and
  `upgrade-from` baselines may legitimately render zero probe Jobs (Helm probes
  are gated on `.Values.e2e.enabled: false` in prod; Kustomize probes exist only
  when the kind overlay adds them). Any Job labeled
  `app.kubernetes.io/component: e2e-probe` rendered in any profile must satisfy
  the contract: Job-level `metadata.labels` include
  `app.kubernetes.io/component: e2e-probe` and
  `metadata.labels["e2e.uplink.io/app"] == <Application name>`;
  renderer-appropriate hook and delete-policy annotations — Helm charts use
  `helm.sh/hook: post-install,post-upgrade` and
  `helm.sh/hook-delete-policy: before-hook-creation,hook-succeeded`; Kustomize
  overlays use Argo CD hooks as in `mosquitto/overlays/kind/job.yaml`
  (`argocd.argoproj.io/hook: PostSync`,
  `argocd.argoproj.io/hook-delete-policy: BeforeHookCreation,HookSucceeded`) or
  an equivalently normalized form — plus bounded `activeDeadlineSeconds`,
  restricted pod/container security context, mounted service-account-token rule,
  no `spec.selector`, all containers/init containers checked, and probe RBAC
  rendered as normal resources rather than hooks. Validation accepts both
  renderer-appropriate hook/delete-policy forms.
- **PSS/dashboards and Vector/rules.** Pod templates in restricted namespaces
  satisfy the restricted profile (privileged exceptions explicit in
  `namespaces:`); dashboards have stable `uid`, no `id`/`version`, use
  `$datasource`, and match datasource variables from the rendered Grafana
  ConfigMap in both profiles. Rendered Vector ConfigMaps parse as YAML;
  pipeline, security, headroom, fixture and Quickwit/Traefik assertions become
  typed checks or `vector test` fixtures; rendered/platform PrometheusRules carry
  documented annotations and dashboard references and pass `promtool`.

No bespoke repository Python validators remain and CI needs no PyYAML or `pip`;
`yamllint` is installed by mise via its PyPI backend (mise-managed Python/uv)
and invoked as the pinned tool; `promtool` is pinned directly through
`aqua:prometheus/prometheus`.

### Layer 2: `repo-check dry-run`

Layer 2 server-side dry-runs every Layer 1 render: all 34 catalogue profiles
(`prod`, `kind`, declared `upgrade-from`) and repository chart/Kustomization
outputs, including `apps` and `argo-cd/overlays/production`:

1. Create disposable single-node kind cluster `astrarium-check` via
   `astrarium-kube` (owned `astrarium-*` name; stale owned cluster removed)
   using the explicit node image from `e2e/kind.yaml`. No workload images or
   registry credentials needed.
2. Apply all rendered CRDs (vendored Argo CD/operator included) with server-side
   apply, wait for Established, then apply rendered `Namespace` objects for real
   with catalogue/app labels (including app-rendered `cnpg-system`; built-in
   `kube-system` exists). Do not apply operator webhook configurations,
   Deployments or controllers; dry-run needs schemas and namespace admission,
   not running operators.
3. Resolve plural names/scopes via API discovery. Namespaced objects without
   `metadata.namespace` default to the app destination namespace (or render
   override); cluster-scoped objects carry no namespace.
4. Server-side apply each object with `ApplyOptions::dry_run()` and strict
   validation, using API-server CRD OpenAPI validation, defaulting and admission
   instead of hand-written OpenAPI-to-JSON-Schema conversion. Unknown GVKs or
   missing CRDs fail rather than being skipped.
5. Report failures with profile, target, group/version/kind, namespace and name,
   collect all failures, exit nonzero. Delete cluster on success; keep on failure.
   No Argo CD controllers, pods, probes or upgrades are installed; those remain
   Layer 3.

This complements RFD 0004's still-planned in-run pre-Application gate in
`astrarium-runtime`: both use `ApplyOptions::dry_run()` and shared helpers, but
Layer 2 validates repository renders pre-merge while the in-run gate validates
each Layer 3 run after namespaces and prerequisite CRDs exist.

### E2E input ownership and CI

Move shared inputs, not a runner, out of `hack/`: `hack/e2e/kind.yaml`,
`hack/e2e/argocd/` and `hack/e2e/values-common.yaml` move to `e2e/`;
`hack/e2e/apps.yaml` is removed and its per-application metadata moves to
`<source.path>/tests/e2e.yaml` files next to chart values files or the app kind
overlay as applicable, and future `tests/cases.yaml`/test fixtures, including
retained `agentgateway.extra_manifests` migrated to `agentgateway/tests/e2e.yaml`
(relative path validated; runtime consumption deferred). Each file has a
top-level `applications:` map keyed by Application name (uniform single/multi-
instance; `vector-agent` and `vector-aggregator` share `vector/tests/e2e.yaml`;
ApplicationSet elements are keyed by element/Application name with no
ApplicationSet-level inheritance). Presence of a key opts in, missing file/key
opts out, probe policy is opt-in with explicit `probe: true` for all six
probe-bearing entries (`grafana`, `magistr`, `spegel`, `stalwart`,
`vector-agent`, `mosquitto`; `vector-aggregator` remains an e2e entry without
`probe: true`), and dormant/disabled apps such as `zigbee2mqtt` keep a valid
dormant file ignored until re-enabled.
`apps/values.yaml` stays production-only (no e2e fields) and
`apps/values.schema.json` contains only chart values fields, not test metadata.
`astrarium.toml` keeps `[catalog]` with `apps` and `common_values`, adds
`e2e_file = "tests/e2e.yaml"` relative to each application's `source.path`
(legacy central `[catalog].e2e` remains supported for other repositories and
mutually exclusive), adds `[[catalog.helm_repositories]]` and
`[catalog.defaults.upgrade]` centrally, and uses `e2e/` paths; `e2e/schema.json`
is Draft-07 strict as defined above. Validation requires e2e-file keys to match
Applications whose `source.path` is that directory (orphan/typo keys fail),
`requires` targets to be opted-in, `from_values` to resolve relative to the
chart directory, rejects Kustomize `upgrade` blocks, and checks all
`*/tests/e2e.yaml` (schema/keys for referenced dirs, schema-only for dormant
unreferenced dirs). For Kustomize, `prod` renders `kustomize build
<source.path>` and `kind` renders `kustomize build <source.path>/overlays/kind`
when present, else `<source.path>`; Helm-only values layers
(`e2e/values-common.yaml`, production `valueFiles`, `<chart>/values-kind.yaml`)
do not apply to Kustomize. Editing `<app>/tests/e2e.yaml` selects the affected
app(s) by source path without treating `apps/values.yaml` as changed; editing
the shared vector file selects both vector apps, as expected. `rwx` moves into
`namespaces:` and leaves `apps/templates/namespaces.yaml` only after a semantic
golden-diff check proves parsed, normalized Kubernetes objects are identical
(ignoring `# Source:` comments, document order and scalar quoting such as `rwx`
vs `"rwx"`; object fields must match). `argocd-applicationset-controller` stays
scaled to zero in `e2e/argocd`: no active ApplicationSet entry is in the
17-entry suite and Layer 2 runs no controllers; enabling it is deferred until an
ApplicationSet app joins Layer 3. Each `e2e/kind.yaml` node declares an explicit
`image:` with a preceding
`# renovate: datasource=docker depName=kindest/node` annotation, replacing
`hack/ci/kind-node-image.txt`.

Astrarium keeps its three host CLIs (`helm`, `kustomize`, `kind`). Image
preflight (registry checks via `reqwest` with existing mirror/auth) and host
pre-pull (pull prefixed image/retag via `bollard`) become internal operations
replacing `validate-ci-images.sh`/`prepare-ci-images.sh`. CI trace runs use
`--no-telemetry --trace-file diagnostics/...json` (OTLP JSON, no Jaeger).

The always-on `Validate Manifests` workflow hosts Layers 1/2: jobs build
`repo-check` from source and run `check`/`dry-run`; the vendored job builds
`revendor` from source for PR validation. `validate-vector-config.yaml` retires
because its contracts run in Layer 1; job names follow RFD 0009.

### Migration phases

1. **RFD:** land this document; no code change is required by the RFD itself.
2. **Tooling hermeticity:** pin `yamllint` (mise PyPI backend, mise-managed
   Python/uv) and `promtool` (`aqua:prometheus/prometheus`) in `mise.toml`,
   refresh `mise.lock`, use mise-pinned `kustomize`, drop `kubectl`, unify on
   `.yamllint.yaml`, remove `pipx`/PyYAML and workflow tool-version envs. The
   scheduled `.github/workflows/revendor-updates.yaml` `component` job (which
   installs `kubectl`/`pipx` yamllint and runs `mise run validate:kustomize`
   and `lint:yaml`) must build/run `repo-check` (or a documented scoped
   invocation for updated components) and drop its `kubectl`/`pipx` setup
   before the old scripts/tasks are deleted.
3. **Catalogue model/schema/relocation:** expose the full-catalogue chart-values
   model and Draft-07 schema tests; add the `E2eFile` type, generated strict
   Draft-07 `e2e/schema.json` (`additionalProperties: false` on structural
   objects) with freshness and negative-mutation tests including an unknown
   field in a dormant file; add per-app `tests/e2e.yaml`
   reader/validation (`applications:` map, key/orphan/requires/`from_values`
   rules, Helm-only upgrade rejection for Kustomize, dormant schema-only
   validation), `[catalog].e2e_file` with legacy `[catalog].e2e` mutually
   exclusive, and central `[catalog.defaults.upgrade]`/
   `[[catalog.helm_repositories]]`; update `astrarium.toml`; migrate
   `hack/e2e/apps.yaml` metadata to `<source.path>/tests/e2e.yaml`, including
   retained `extra_manifests`:
   `agentgateway.extra_manifests` (`argo-cd/overlays/production/manifests/repository.cr-agentgateway-dev.yaml`)
   moves to `agentgateway/tests/e2e.yaml`, is modeled in strict
   `E2eFile`/`E2eApp` schema, and validates relative path form; Astrarium
   runtime retains/ignores it with no behavior change and any runtime
   consumption is deferred. Probe policy is opt-in and current `hack/e2e/apps.yaml`
   has no `probe` fields: add `probe: true` to every probe-bearing entry's e2e
   file, naming Helm `grafana`, `magistr`, `spegel`, `stalwart` and
   `vector-agent`, plus Kustomize `mosquitto` (`mosquitto/tests/e2e.yaml`) —
   six entries total. Keep `vector-aggregator` in `vector/tests/e2e.yaml`
   without `probe: true` (only `vector-agent` renders a probe Job; an aggregator
   probe requires adding a probe Job to the chart first). Add missing
   Job-level `metadata.labels` (`e2e.uplink.io/app: mosquitto`,
   `app.kubernetes.io/component: e2e-probe`) to
   `mosquitto/overlays/kind/job.yaml`, and apply the same Job-level labels/probe
   flag to any other Kustomize overlay probe-bearing app. Move shared inputs to
   `e2e/`; move `rwx` after the semantic golden diff; add Renovate-annotated
   node images; and update RFD 0003/0005 via forward links or focused
   amendments.
4. **Layer 1:** add crate, tool-less constructor, `TemplateRenderer`, catalogue
   and repository chart/Kustomization profiles (including Kustomize `prod`
   `<source.path>` and `kind` `<source.path>/overlays/kind`-when-present rules,
   with Helm-only values layers excluded), native tools, typed policies (root
   app-of-apps, namespace exemptions, probe contract accepting both Helm and
   Argo CD hook forms, kind-profile non-vacuity), schema validation of
   `apps/values.yaml` and all `*/tests/e2e.yaml` including dormant files, a
   test asserting the expected six-entry probe-bearing set (`grafana`,
   `magistr`, `spegel`, `stalwart`, `vector-agent`, `mosquitto`) is opted in so
   no probe-bearing chart is silently unchecked, and negative fixtures (unknown
   dormant field, orphan keys, Kustomize upgrade block); run non-required until
   green.
5. **Layer 2:** implement `dry-run` over every Layer 1 render with
   `astrarium-check`; keep non-required until green on a PR head.
6. **Required-check cutover:** add new check names to the `PR before merge`
   ruleset only after green on a PR head; remove old required names before
   deleting their jobs so none is pending. Confirm the scheduled
   `revendor-updates.yaml` `component` job validates updates with
   source-built `repo-check` and no `kubectl`/`pipx` setup, then delete old
   validation jobs, `validate-vector-config.yaml` and `hack/ci` scripts; update
   tasks/docs.
7. **E2E cleanup/release sequencing:** land Astrarium image preflight/host
   pre-pull, release a version containing it, verify the e2e workflow with the
   released binary, switch traces to `--no-telemetry --trace-file`, drop Jaeger
   compose steps, then delete old image scripts/references. Wire the shared
   `ApplyOptions::dry_run()` helper into `astrarium-runtime` as the planned RFD
   0004 in-run Layer 3 gate in a follow-up.
8. **Cleanup/follow-ups:** delete `hack/`, update `AGENTS.md`, chart READMEs and
   docs, and open a follow-up PR marking this RFD `committed`. Defer enabling
   the ApplicationSet controller until an ApplicationSet-based e2e app is added
   to Layer 3 with its own test.

## Drawbacks

- `repo-check` is a new binary to maintain; checks change through Rust review,
  and repository-specific scope means other repositories cannot reuse it.
- The dry-run makes Docker and kind a requirement of every PR, adding runner
  time and kind/API-server flakiness to a required check. It validates schemas
  and admission without running operators or pods, so it complements rather
  than replaces pod-booting Layer 3 e2e.
- Chart-local e2e metadata spreads test declarations across chart directories
  and requires upkeep of per-app files, dormant files and `e2e/schema.json`;
  relocation also leaves a transition period and needs an Astrarium release
  before old image scripts can be deleted.
- Translating Python assertions and Vector checks into typed policies and
  fixtures can lose coverage unless each migrated contract is reviewed with
  golden fixtures; broadening coverage to every chart/Kustomization expands the
  required-check surface and can expose latent issues.

## Rationale and alternatives

- **Pure conftest/Rego plus bash.** Rego handles rendered-YAML policy, but typed
  catalogue loading, render-once profiles with isolated Helm state, schema
  generation and `ApplyOptions::dry_run()` remain; bash glue recreates today's
  problems and adds another runtime. Rejected.
- **Off-the-shelf `ct` or `kube-score`.** `ct` is changed-chart oriented and
  unaware of the catalogue, profiles, AppProject permissions, probe contract or
  chart-local e2e metadata; `kube-score` is a generic workload linter, not a
  cross-resource policy tool, and neither performs API-server dry-run. Rejected.
- **Extend Astrarium directly.** Repository-specific validation would violate RFD
  0002 G1 (manifest-driven, not repository paths) and G8 (only `helm`,
  `kustomize`, `kind`), and tie CI releases to the e2e runner. A separate
  unpublished crate reuses libraries without changing Astrarium's surface.
  Rejected.
- **Rewrite the scripts in Python.** Duplicates catalogue/render semantics
  already in Rust, adds bespoke Python validators/PyYAML management, and cannot
  use `ApplyOptions::dry_run()`, `HelmHome` or the kube client. Rejected.
- **Hand-written OpenAPI-to-JSON-Schema conversion.** Translating CRD OpenAPI v3
  for `kubeconform` duplicates API-server validation (structural schemas,
  defaulting, CEL) and drifts; a real kind API server with
  `ApplyOptions::dry_run()` is authoritative. Rejected.
- **Replace Astrarium with kuttl or Chainsaw.** They test manifests but do not
  orchestrate Argo CD health, sync ordering, PostSync Helm hooks, the chart
  repository, registry mirrors, diagnostics or upgrade probes. Rejected.
- **Do nothing.** Scripts keep drifting from Astrarium, CRs stay unvalidated,
  probe contracts stay partly vacuous, and the documented server gate stays
  unimplemented. Rejected.

## Prior art

- RFDs 0002, 0003, 0004, 0005, 0006, 0007 and 0009 define the orchestrator,
  manifest/catalog and selection contract, server dry-run gate, cluster/registry/
  telemetry design, CI/release conventions, crate rules and workflow naming
  extended or amended here.
- [kubeconform](https://github.com/yannh/kubeconform), Kubernetes OpenAPI
  schemas, `kubectl apply --dry-run=server` and `kube-rs`
  `PatchParams::dry_run` inform offline and server validation; [Helm schema
  files](https://helm.sh/docs/topics/charts/#schema-files) and
  [schemars](https://graham.cool/schemars/) inform Draft-07 schema generation;
  [promtool unit testing](https://prometheus.io/docs/prometheus/latest/configuration/unit_testing_rules/)
  and [Vector unit tests](https://vector.dev/docs/reference/configuration/unit-tests/)
  provide native fixtures.
- `chart-testing` (`ct`) and `kube-score` inform declarative chart cases;
  `kuttl` and `Chainsaw` remain prior art for declarative Kubernetes tests
  (RFD 0002).

## Unresolved questions

- **Must answer before `published`:** is kind fast and reliable enough as a
  required check on every PR, including fork PRs without registry secrets? The
  design assumes no secrets because only CRDs and Namespaces are applied; confirm
  the timeout budget on the pinned runner.
- **Must answer before `published`:** should `Validate vendored manifests`
  remain separate or run from the same workflow? Either way it builds `revendor`
  from source on PRs.
- **Can be deferred:** exact Astrarium image preflight/host pre-pull command
  spelling (reqwest checks, bollard pulls, no `docker` CLI is normative), and
  whether `repo-check` emits annotations, SARIF or per-entry JSON for
  #705/#706/#707.
- **Can be deferred:** the forward-link/amendment wording in RFD 0003/0004/0005
  and whether `[render].dry_run` is renamed or split when the RFD 0004 in-run
  server-side gate is wired into `astrarium-runtime`.

## Future possibilities

- Use `repo-check` per-entry/profile results for selective local checks and CI
  annotations without weakening required checks.
- Add typed policies for more chart conventions (template naming, Renovate
  annotations, image digests) as they become contracts.
- Enable `argocd-applicationset-controller` in `e2e/argocd` and add an
  ApplicationSet-based app to the Layer 3 suite once a test exercises it.
- Wire the shared `ApplyOptions::dry_run()` helper into `astrarium-runtime` for
  the planned RFD 0004 in-run Layer 3 gate.
- Share workspace build/cache setup for `repo-check`, `revendor` and `astrarium`,
  and add `repo-check` to a merge queue if dry-run time grows.
