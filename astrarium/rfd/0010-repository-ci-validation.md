---
authors: ["mkroman <173308+mkroman@users.noreply.github.com>"]
state: discussion
discussion: "https://github.com/mkroman/k8s/pull/763"
labels: [software, ci, testing]
---
# RFD 0010: Repository CI validation
## Summary
Replace `hack/ci` shell/Python validation with `repo-check`, an unpublished Rust crate in the Astrarium workspace: one render per catalogue
entry/chart/Kustomization, native tools, typed policies, and API-server dry-run. Astrarium stays the pod-booting e2e runner with chart-local metadata.

| Layer | Mechanism | Scope | Gate |
| --- | --- | --- | --- |
| **1** | `repo-check check` | Offline: 34 entries, 26 charts, 24 Kustomizations, schemas, tools, policies | Required every PR |
| **2** | `repo-check dry-run` | Kind API server: real CRDs/Namespaces; SSA dry-run of every Layer 1 render | Required every PR |
| **3** | `astrarium run`/`upgrade` | Pod-booting Argo CD sync, probes, cold-image/upgrade tests for the 17-entry suite | Change-gated matrix |
## Motivation
Verified gaps:
- **Three catalog resolutions:** `apps` chart, `hack/ci` scripts (`validate-helm.sh`, `validate-e2e-contract.sh`, `validate-ci-images.sh`,
  `test-vector-config.py`) and `[catalog]` adapter differ: adapter rejects wildcards and falls back to first project destination; chart defaults missing
  destinations to app name. Private types omit chart keys (`repository`, `argocdNamespace`, `argoCDApplication`, `spec`) and fields (`finalizers`, retry,
  project pass-throughs, ApplicationSet source options), converting only 17/34 entries.
- **Ambient state/rework:** scripts add `ci-N`/`case-N` repos to ambient Helm config; Vector adds `~/.config/helm`; `mise.toml` locks Helm tasks; each
  script copies charts and reruns `helm dependency build`.
- **Weak checks:** `kubeconform -strict -ignore-missing-schemas` ships no CR schemas, so `Application`, `AppProject`, `Certificate`, `ServiceMonitor`,
  `PrometheusRule`, `SealedSecret` bypass validation; `test-vector-config.py` substring-matches raw templates; `validate-dashboards.py` regex-parses
  `grafana/templates/configmap.datasources.yaml`; `promtool` never runs offline.
- **Probe/coverage:** `validate-e2e-contract.sh` visits 17 entries, matches 6 (5 chart dirs; vector apps share `vector`), skips Kustomize `mosquitto`,
  passes vacuously with no probe, checks only `containers[0]`. Probe RBAC, `spec.selector`, BusyBox rules, new-chart schemas, AppProject allowlists
  (`validate-app-of-apps.sh` checks only `Application/apps`) and namespace completeness (`rwx` hardcoded in `apps/templates/namespaces.yaml`) are
  review-only; `ApplyOptions::dry_run()` is tested but unused, `[render].dry_run` local only; static jobs skip unreferenced `values-kind.yaml`.
- **Tooling drift:** `.yamllint.yaml` + `hack/ci/yamllint.yaml`; `kubectl`/`yamllint` outside mise (`azure/setup-kubectl`, `pipx`, manual steps);
  `kubectl kustomize` despite mise-pinned `kustomize`; local `validate:vendored` runs `cargo run ... revendor`, CI uses newest attested release.
## Goals and non-goals
- **Goals:** full-catalogue chart-values model; isolated-Helm render per profile; all 34 entries/26 charts/24 Kustomizations; native tools + typed
  policies; required Layer 2 (`ApplyOptions::dry_run()`); mise-pinned tools, no bespoke repo Python/PyYAML; source-built validators; no `paths:` filters.
- **Non-goals:** replacing Astrarium Layer 3 pod-booting e2e, probes, Argo CD waits or upgrades; ApplicationSet controllers without an e2e test; adding
  CLIs to Astrarium (`helm`, `kustomize`, `kind`); generic product/test DSL; replacing `revendor check`; changing `apps` rendering;
  controllers/webhooks/workloads/probes in dry-run.
## Relationship to RFDs and open PRs
Focused amendments/forward links for RFDs 0003/0004/0005; published RFD history is never silently rewritten.

| RFD | Relationship |
| --- | --- |
| **0002** | G1/G8/N6: top-level `repo-check` keeps generic crates repository-free; Astrarium keeps three CLIs; e2e stays Astrarium. |
| **0003** | Per-app `[catalog].e2e_file = "tests/e2e.yaml"` replaces central `[catalog].e2e` here; legacy central `e2e` supported elsewhere, mutually exclusive. Adds repos/defaults, `e2e/` inputs, model separation, path selection. |
| **0004** | In-run pre-Application gate still unwired (`ApplyOptions::default()`; `[render].dry_run` local). Layer 2 complements via shared `ApplyOptions::dry_run()`; in-run Layer 3 gate planned. Helm-only upgrade. |
| **0005** | Owns kind config, mirrors, host pulls, Jaeger/telemetry. Moves kind/Argo CD inputs to `e2e/`, pins node images, moves preflight/pull to Astrarium (`reqwest`/`bollard`), drops Jaeger in CI. |
| **0006** | PR checks build `repo-check`/`revendor` from source; `rust-release.yaml` uses `--package "${PROJECT}"`; releases + `setup-release-binary` remain for Layer 3 app-only runs. |
| **0007** | Workspace rules (`publish = false`, `foo.rs` + `foo/`, lints, fakes, CI-only cluster tests); shell-validation and `hack/e2e` cleanup. |
| **0009** | New/changed jobs follow naming rules; ruleset cutover follows sequencing below. |

**Open PR directions #705/#706/#707** (change gating, semantic catalog selection, repo change scopes): compatible; `repo-check` can emit per-entry results.
Layers 1/2 cover every target, so required checks use no `paths:` filters; gating remains for heavy e2e.
## Architecture and crate placement
`repo-check` lives at `astrarium/crates/repo-check/` (`publish = false`, binary crate, top of workspace DAG); no generic crate depends on it. Repository
paths, fixtures and policies stay in `repo-check`.

| Shared crate | Reuse / addition |
| --- | --- |
| `astrarium-render` | `HelmHome`, `RetryPolicy`, chart copy/metadata, `merged_values`; raw `TemplateRenderer` (profiles without packaging). |
| `astrarium-kube` | `KubeClient`/`KubeApi`, discovery/apply, `ApplyOptions::dry_run()`, kind lifecycle; no `kubectl`. |
| `astrarium-toolchain` | Command execution/timeouts/redaction; tool-less `CommandSpec { tool: None, .. }`; `Tool` stays `Helm \| Kustomize \| Kind`. |
| `astrarium-suite` | Full-catalogue chart-values model/reader (34 entries, no test metadata) + separate `E2eFile`; `e2e_file`/legacy `e2e`, repos/defaults; `schemars`. |
| `rust-release.yaml` | `cargo build --locked --release --target "${TARGET}" --package "${PROJECT}"`; workspace CI tests/builds all members. |

**Binary provenance.** PR jobs build `repo-check`/`revendor` from source. `setup-release-binary` stays the tag-release lifecycle for Astrarium/Revendor
binaries: resolve version, download, verify checksum and `gh attestation verify`, cache; Layer 3 app-only jobs and scheduled Revendor updates may consume
them. `repo-check` is never released/cached.
## Layer 1: offline checks
`repo-check check` replaces `lint:yaml`, manifest `validate:*`, dashboard and Vector checks: one render per profile, native tools and typed policies, no
cluster, Python validators, PyYAML, `yq` or `jq`.

| Profile | Inputs |
| --- | --- |
| `prod` | Helm defaults + production `valueFiles`; Kustomize: `kustomize build <source.path>`. |
| `kind` | Helm: `common_values`, production `valueFiles`, `<chart>/values-kind.yaml`; Kustomize: `<source.path>/overlays/kind` if present else base. Helm values never apply to Kustomize. |
| `upgrade-from` | Helm only: `kind` inputs + `upgrade.from_values`; rejected for Kustomize. |
| Repository charts | All 26 tracked `Chart.yaml` dirs, including undeployed `kanidm`, `ser2net`, `zigbee2mqtt`, `apps`, wrappers. |
| Repository Kustomizations | All 24 tracked `kustomization.yaml` files, including `argo-cd/base`, `argo-cd/overlays/production`, `e2e/argocd` (formerly `hack/e2e/argocd`), `monitoring/prometheus/rules`. |
| Chart cases | `<chart>/tests/cases.yaml` `render` and `mustFail` cases. |
| E2e metadata | All `*/tests/e2e.yaml` files including dormant ones; not a Helm values profile. |

One `HelmHome` registers repos once; one dependency build per chart copy reuses `RetryPolicy`. Values merge through `astrarium-render` as JSON `-f` files,
never `--set`; chart cases serialize structured `values` to JSON. Render namespace defaults to app destination (or `[render].namespace`).
`helm lint --strict` runs for normal charts; wrappers without `templates/` skip strict lint but still render/validate. Kustomize uses mise-pinned CLI.

| Check | Behavior |
| --- | --- |
| Validators | `helm lint`/render; `kustomize build`; `yamllint`; `vector validate --no-environment --deny-warnings` + `vector test`/VRL; `promtool check/test rules`. |
| Kubeconform | `kubeconform -strict` validates available schemas only (built-in kinds strictly; unknown CR schemas skipped); Layer 2 validates missing CR schemas against the API server. |
| YAML scope | Root `.yamllint.yaml` has no ignore patterns; discovery excludes `templates/`, `charts/`, `.github/workflows/`; Helm templates use `helm lint`, workflows `jactionlint`. |
| Coverage | All 34 entries (27 applications + 7 ApplicationSet elements), 26 charts, 24 Kustomizations validated; undeployed targets skip only destination/project and Layer 3 policies. |
| Root app: apps | Replaces `validate-app-of-apps.sh`: `Application/apps` has `ServerSideApply=true`, `ServerSideDiff=true`. |
| Root app: argo-cd | `apps` renders `Application/argo-cd` with `ApplyOutOfSyncOnly=true`, `ServerSideApply=true`, `ClientSideApplyMigration=false`, `automated.prune=false`, `automated.selfHeal=true`. |
| Dashboards | Rendered Grafana datasource ConfigMap (not template text): stable `uid`, no numeric `id`/`version`, `$datasource`/allowed variable panel+target refs; datasource variables match rendered datasource names in `prod`/`kind`. |
| Vector/rules | Vector ConfigMaps parse as YAML; pipeline/security/headroom/Quickwit/Traefik checks become typed policies or `vector test`; PrometheusRules carry annotations/dashboard refs and pass `promtool`. |
| Tooling | No bespoke repository Python validators/PyYAML; `yamllint` via mise PyPI backend (mise-managed Python/uv); `promtool` via mise `aqua:prometheus/prometheus`. |
## Layer 2: `repo-check dry-run`
Layer 2 dry-runs every Layer 1 render: all 34 catalogue profiles (`prod`, `kind`, declared `upgrade-from`) plus repository chart/Kustomization outputs,
including `apps` and `argo-cd/overlays/production`.
1. Create disposable single-node kind cluster `astrarium-check` via `astrarium-kube` (owned `astrarium-*`; stale owned removed) with explicit
   `e2e/kind.yaml` image; no workload images/registry creds.
2. Apply all rendered CRDs (vendored Argo CD/operator) server-side; wait Established; apply rendered `Namespace` objects for real with catalogue/app labels
   (incl. app-rendered `cnpg-system`; `kube-system` exists). No operator webhooks/Deployments/controllers.
3. Resolve plural names/scopes via API discovery; namespaced objects without `metadata.namespace` default to app destination (or render override);
   cluster-scoped carry none.
4. Server-side apply each object with `ApplyOptions::dry_run()` and strict validation: API-server CRD OpenAPI/defaulting/admission, not hand-written
   OpenAPI-to-JSON-Schema conversion. Unknown GVK/missing CRD fails.
5. Report failures with profile, target, group/version/kind, namespace/name; collect all, exit nonzero. Delete cluster on success, keep on failure. No Argo
   CD controllers/pods/probes/upgrades here (Layer 3).

**Workflow hosting.** Always-on `Validate Manifests` hosts Layers 1/2: jobs build `repo-check` from source and run `check`/`dry-run`; its vendored job
builds `revendor` from source for PR validation. `validate-vector-config.yaml` retires because its contracts move into Layer 1.
## Layer 3: Astrarium e2e
Astrarium remains the pod-booting runner for the 17-entry suite (all current entries are direct applications) and keeps its three host CLIs (`helm`,
`kustomize`, `kind`). Shared inputs move from `hack/e2e/` to `e2e/`: `kind.yaml` with explicit Renovate-annotated `kindest/node` `image:`, headless
`argocd/` overlay (ApplicationSet controller stays scaled to zero; deferred until an ApplicationSet app/test joins Layer 3), `values-common.yaml`
(`global.e2e`), `schema.json`.

Image preflight (registry checks via `reqwest` with existing mirror/auth) and host pre-pull (prefixed pull/retag via `bollard`) become internal
operations replacing `validate-ci-images.sh`/`prepare-ci-images.sh`. CI trace runs use `--no-telemetry --trace-file diagnostics/...json` (OTLP JSON file
exporter, no Jaeger compose steps).
## Data ownership, schemas and selection
| Owner | Location | Contract |
| --- | --- | --- |
| Production values | `apps/values.yaml` | Production-only, no `e2e` fields. `apps/values.schema.json` covers chart values only, no test metadata. |
| Per-app e2e metadata | `<source.path>/tests/e2e.yaml` | `applications:` map keyed by Application name (uniform single/multi-instance); `vector-agent`/`vector-aggregator` share `vector/tests/e2e.yaml`; AppSet element keys, no inheritance. |
| Suite-wide inputs | `e2e/` | `kind.yaml`, `argocd/`, `values-common.yaml`, generated `schema.json`. |
| Shared defaults/repos | `astrarium.toml` | `[catalog]` uses `apps`, `e2e_file`, `common_values`; shared `[catalog.defaults.upgrade]`, `[[catalog.helm_repositories]]` central; legacy central `[catalog].e2e` elsewhere, mutually exclusive. |

Each e2e file sits beside chart values files, the app kind overlay, or future fixtures. `[catalog].e2e_file = "tests/e2e.yaml"` is relative to each
`source.path`; `common_values = "e2e/values-common.yaml"`.
### E2e file validation
- Presence of a key opts app into Layer 3; missing file/key opts out; `probe: true` is explicit. Keys must match Applications whose `source.path` is that
  directory; orphan/typo/duplicate keys fail; dormant apps (e.g. `zigbee2mqtt`) keep a valid dormant file (unreferenced dirs schema-only).
- `requires` targets must be opted-in. `from_values` resolves relative to chart directory. `upgrade`/`from_values` is Helm-only (runtime rejects non-Helm
  upgrades; RFD 0004 packages Helm charts); Layer 1/e2e validation rejects Kustomize `upgrade` blocks until a mechanism exists (negative test).
- `extra_manifests` is retained metadata in strict `E2eFile`/`E2eApp` schema, validated as repo-root-relative non-escaping paths;
  `agentgateway.extra_manifests` (`argo-cd/overlays/production/manifests/repository.cr-agentgateway-dev.yaml`) moves to `agentgateway/tests/e2e.yaml`;
  runtime retains/ignores it, consumption deferred.
- `repo-check` validates all `*/tests/e2e.yaml` including dormant files: schema + keys for referenced dirs, schema-only for unreferenced ones.
### Generated schemas and magic comments
- Both schemas use `schemars::generate::SchemaSettings::draft2020_12()` as **JSON Schema 2020-12**,
  `$schema: https://json-schema.org/draft/2020-12/schema`; Helm 4 validates the `apps` values schema.
- `apps/values.schema.json` excludes test metadata; `apps/values.yaml` starts with `# yaml-language-server: $schema=./values.schema.json` then a blank line.

| Chart-values object | Covered fields |
| --- | --- |
| Top level | `repository`, `argocdNamespace`, `argoCDApplication`, `spec`, `projects`, `namespaces`, `applications`, `applicationSets`. |
| Projects | `name`, `description`, `destinations`, `sourceRepos`, whitelist/blacklist entries (optional `name`), `finalizers`/`useDefaultFinalizers`; pass-through `orphanedResources`, `roles`, `syncWindows`, `permitOnlyProjectScopedClusters`, `sourceNamespaces`. |
| Applications | `name`, `project`, `destination`, `annotations`, `finalizers`/`useDefaultFinalizers`/`useDefaultSyncPolicy`, `source`/`sources`, Helm values, `syncPolicy` (automated/syncOptions/retry). |
| ApplicationSets: source | `repoURL`, `path`, `targetRevision`, non-`helm` pass-through; `helm.valueFiles` from element `valueFile`; `source.helm` rejected. |
| ApplicationSets: rest | `name`, `project`, `annotations`, `preserveResourcesOnDeletion`, elements (`project` overrides AppSet, `namespace` default element name, required `valueFile`), `syncPolicy`. |
| Namespaces | `name`, `labels`. |

- Strictness: structural objects use `additionalProperties: false` (`deny_unknown_fields`); explicit pass-through maps/subtrees and label/annotation maps
  allow extra properties. Keys ignored when auditing `apps/values.yaml` must be modeled or removed, not hidden behind a permissive schema. Tests validate
  the real file, reject negative mutations (missing required key, bad type, unknown structural key), and check freshness.
- `e2e/schema.json` comes from `E2eFile` with strict `additionalProperties: false` (`deny_unknown_fields`) on `E2eFile`, `applications` entries and
  `E2eApp` fields; explicit open map/pass-through fields (labels, annotations, resources, extra paths) may allow extra properties. Unknown fields/typos
  fail, including dormant schema-only files.
- Magic comments are header comments at the top of the file. `apps/values.yaml` starts with
  `# yaml-language-server: $schema=./values.schema.json` followed by a blank line; each `tests/e2e.yaml` starts with
  `# yaml-language-server: $schema=../../e2e/schema.json` (`../../../e2e/schema.json` for nested
  `monitoring/cluster-exporters/tests/e2e.yaml`), then a `#` separator line, ordinary comment lines, and the populated `applications:` map.
- Freshness (`repo-check schema --check` + Rust tests) and negative-mutation tests cover missing required keys, bad types, unknown structural fields,
  unknown field in a dormant file, orphan/duplicate keys, `requires` outside suite, and Kustomize `upgrade` blocks.

**Selection.** Edits under `<source.path>/tests/e2e.yaml` stay inside app source path: `astrarium plan` selects owning app(s) by path without treating
`apps/values.yaml` as changed; editing `vector/tests/e2e.yaml` selects both vector apps. Shared `e2e/` inputs select all apps; catalogue edits follow 0003.
## Probe contract
Probe policy is opt-in via `probe: true`; `hack/e2e/apps.yaml` has no `probe` fields. Migration adds it to the **six** probe-bearing entries: Helm
`grafana`, `magistr`, `spegel`, `stalwart`, `vector-agent`; Kustomize `mosquitto`. `vector-aggregator` stays an e2e entry without `probe: true`
(`vector/tests/e2e.yaml` keeps both keys, only `vector-agent` opts in); an aggregator probe needs an actual probe Job first.

| Aspect | Rule |
| --- | --- |
| Profile scope | `kind`: each `probe: true` entry renders >=1 probe Job; `prod`/`upgrade-from` may render zero (Helm gated off in prod; Kustomize only in kind overlay). Any `e2e-probe` Job in any profile meets contract. |
| Job-level | `metadata.labels`: `app.kubernetes.io/component: e2e-probe`, `e2e.uplink.io/app: <Application name>`. `activeDeadlineSeconds > 0`; no `spec.selector`. |
| Hooks: Helm | `helm.sh/hook: post-install,post-upgrade`; `helm.sh/hook-delete-policy: before-hook-creation,hook-succeeded`. |
| Hooks: Kustomize | `argocd.argoproj.io/hook: PostSync`; `argocd.argoproj.io/hook-delete-policy: BeforeHookCreation,HookSucceeded` (`mosquitto/overlays/kind/job.yaml`). Both forms accepted. |
| Pod / containers | Pod and all containers/init-containers use restricted security context; pod spec carries `automountServiceAccountToken` key explicitly (false when no token needed). |
| RBAC | Probe RBAC renders as normal resources, never hooks. |
| Migration | Add `probe: true` to six entries and `mosquitto/tests/e2e.yaml`; add Job labels (`e2e.uplink.io/app: mosquitto`, `app.kubernetes.io/component: e2e-probe`) to `mosquitto/overlays/kind/job.yaml` (and other Kustomize probe apps). Test asserts six-entry set opted in. |
## Namespace and policy exemptions
- Every rendered object's group/kind/namespace must be allowed by its AppProject whitelist/blacklist (including chart defaults).
- Every application/project destination namespace must be declared in `namespaces:` with production labels, or be an explicit commented exemption: built-in
  pre-existing `kube-system` (used by `sealed-secrets` and the `cert-manager` project; never managed by `apps`) or app-rendered `cnpg-system` (rendered by
  `cloudnative-pg` manifests). Not a wildcard; adding them to `namespaces:` duplicates/claims ownership and changes the chart. `rwx` is not exempt and
  moves into `namespaces:` with identical metadata.
- `rwx` migration uses semantic golden diff: parsed, normalized Kubernetes objects identical before/after, ignoring `# Source:` comments, document order
  and scalar quoting (`rwx` vs `"rwx"`); object fields must match.
- Pod templates in restricted-labelled namespaces satisfy the restricted profile; privileged exceptions stay explicit in `namespaces:` labels.
## Migration phases
1. **RFD:** land this document; no code change is required by the RFD itself.
2. **Tooling hermeticity:** pin `yamllint` (mise PyPI backend, mise-managed Python/uv) and `promtool`
   (`aqua:prometheus/prometheus`) in `mise.toml`, refresh `mise.lock`, use mise-pinned `kustomize`, drop `kubectl`, unify
   `.yamllint.yaml`, remove `pipx`/PyYAML and tool-version envs. Migrate `.github/workflows/revendor-updates.yaml`
   `component` job (`kubectl`/`pipx` yamllint, `mise run validate:kustomize`/`lint:yaml`) to build/run `repo-check` or
   documented scoped invocation and drop `kubectl`/`pipx` **before** old scripts/tasks are deleted.
3. **Model, schemas and relocation:**
   - **Model/schemas:** chart model + `E2eFile`; 2020-12 schemas via `SchemaSettings::draft2020_12()`, strict rules, freshness/negative tests, magic comments.
   - **Catalog config:** `[catalog].e2e_file` (legacy `e2e` exclusive), `[catalog.defaults.upgrade]`/`[[catalog.helm_repositories]]`, update `astrarium.toml`.
   - **Metadata:** move `hack/e2e/apps.yaml` entries to `<source.path>/tests/e2e.yaml` incl. `agentgateway.extra_manifests`;
     add `probe: true` to six entries; add Job labels to `mosquitto/overlays/kind/job.yaml` and `probe: true` to
     `mosquitto/tests/e2e.yaml` (same for other Kustomize probe apps).
   - **Layout/rename:** move shared inputs to `e2e/`, `rwx` into `namespaces:` after semantic diff, add Renovate node images; update RFD 0003/0005 links.
4. **Layer 1:** add crate, tool-less `CommandSpec`, `TemplateRenderer`, all profiles/tools/schemas/policies (root
   app-of-apps, namespace exemptions, probe hooks/non-vacuity), six-entry probe-set test, negative fixtures (dormant
   unknown field, orphan/duplicate keys, Kustomize upgrade); non-required until green.
5. **Layer 2:** implement `repo-check dry-run` over every Layer 1 render with `astrarium-check`; non-required until green on a PR head.
6. **Required-check cutover:** add new check names to `PR before merge` ruleset only after green on a PR head; remove old
   required names before deleting jobs so none is pending. Confirm `revendor-updates.yaml` validates via `repo-check` with
   no `kubectl`/`pipx`, then delete old validation jobs, `validate-vector-config.yaml` and `hack/ci` scripts; update
   tasks/docs.
7. **E2E cleanup/release sequencing:** land Astrarium image preflight/host pre-pull, release version containing it, verify
   e2e workflow with released binary, switch traces to `--no-telemetry --trace-file`, drop Jaeger compose steps, delete old
   image scripts/references. Wire shared `ApplyOptions::dry_run()` helper into `astrarium-runtime` as planned RFD 0004
   in-run gate follow-up.
8. **Cleanup:** delete `hack/`, update `AGENTS.md`/docs, follow-up PR marks RFD `committed`; defer ApplicationSet controller until an appset app joins Layer 3.
## Drawbacks and rejected alternatives
**Drawbacks**
- `repo-check` is a new binary to maintain; repository scope limits reuse elsewhere.
- Layer 2 adds Docker/kind runner time/flakiness; validates schemas/admission without operators/pods, complementing not replacing Layer 3.
- Chart-local metadata spreads declarations; dormant-file/schema upkeep and an Astrarium release before removing old image scripts.
- Translating Python assertions/Vector checks into typed policies/fixtures risks coverage without golden-fixture review; broader coverage exposes latent issues.
**Rejected alternatives**

| Alternative | Why rejected |
| --- | --- |
| Pure conftest/Rego + bash | Typed catalog loading, render-once isolated Helm state, schema generation and `ApplyOptions::dry_run()` remain; bash adds runtime and old problems. |
| Off-the-shelf `ct`/`kube-score` | `ct` is changed-chart oriented; `kube-score` is a generic linter; neither covers catalog/AppProject/probe/chart-local contracts or API dry-run. |
| Extend Astrarium directly | Violates RFD 0002 G1/G8 (manifest-driven; only `helm`/`kustomize`/`kind`); couples releases to e2e runner. |
| Python rewrite | Duplicates Rust model/render; needs PyYAML/venv; cannot use `ApplyOptions::dry_run()`, `HelmHome`, kube client. |
| Hand-written OpenAPI-to-JSON-Schema | Duplicates API-server schemas/defaulting/CEL; real dry-run is authoritative. |
| kuttl/Chainsaw instead of Astrarium | No Argo CD health/sync/PostSync hook/chart repo/mirror/diagnostics/upgrade orchestration. |
| Do nothing | Scripts drift; CRs unvalidated; probe contracts partly vacuous; documented server gate unimplemented. |
## References and prior art
- RFDs 0002-0007, 0009: orchestrator, catalog/selection, dry-run gate, cluster/registry/telemetry, CI/release, testing/structure, naming.
- [JSON Schema spec](https://json-schema.org/specification), [2020-12](https://json-schema.org/draft/2020-12),
  [schemars `draft2020_12`](https://docs.rs/schemars/latest/schemars/generate/struct.SchemaSettings.html#method.draft2020_12).
- [kubeconform](https://github.com/yannh/kubeconform), Kubernetes OpenAPI, `kubectl apply --dry-run=server`, `kube-rs` `PatchParams::dry_run`.
- [Helm](https://helm.sh/docs/topics/charts/#schema-files); [promtool](https://prometheus.io/docs/prometheus/latest/configuration/unit_testing_rules/);
  [Vector unit tests](https://vector.dev/docs/reference/configuration/unit-tests/).
- `chart-testing` (`ct`), `kube-score`, [kuttl](https://github.com/kudobuilder/kuttl), [Chainsaw](https://kyverno.github.io/chainsaw/) are prior art.
## Open questions and future possibilities
- **Must answer before `published`:** is kind fast/reliable as a check on every PR incl. forks without secrets? Confirm timeout; should
  `Validate vendored manifests` remain a separate required check or run in the `Validate Manifests` workflow?
- **Deferred:** image preflight/pull CLI; `repo-check` annotations/SARIF/per-entry JSON for #705/#706/#707; RFD 0003/0004/0005 links, `[render].dry_run` naming.
- **Future:** local checks/annotations; more chart policies; enable appset controller with test; wire in-run dry-run helper; shared cache/merge queue.
