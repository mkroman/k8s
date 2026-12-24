---
authors: ["mkroman <173308+mkroman@users.noreply.github.com>"]
state: discussion
discussion: "https://github.com/mkroman/k8s/pull/763"
labels: [software, ci, testing]
---

# RFD 0010: Repository CI validation

## Summary

Replace `hack/ci` shell/Python validation with `repo-check`, an unpublished Rust crate in the Astrarium workspace. It renders each catalogue entry or repository chart/Kustomization once, runs native validators and typed cross-resource policies, and validates every render against a real Kubernetes API server in dry-run mode. Astrarium remains the pod-booting e2e runner; its metadata becomes chart-local, and its 17-entry suite is selected by explicit per-app opt-in.

| Layer | Mechanism | Scope | Gate |
| --- | --- | --- | --- |
| **Layer 1** | `repo-check check` | Offline: all 34 catalogue entries, 26 chart directories, 24 Kustomizations, schemas, tools, policies | Required every PR |
| **Layer 2** | `repo-check dry-run` | Kind API server: CRDs/Namespaces applied for real; SSA dry-run of every Layer 1 render | Required every PR |
| **Layer 3** | `astrarium run` / `upgrade` | Pod-booting Argo CD sync, probes, cold-image and upgrade tests for the 17-entry suite | Change-gated matrix |

```text
manifests + charts + Kustomizations + per-app tests/e2e.yaml
  -> Layer 1: repo-check check (render once, native tools, policies, schemas)
  -> Layer 2: repo-check dry-run (kind API-server SSA dry-run)
  -> Layer 3: Astrarium run/upgrade (pods, probes, upgrades)
  -> CI: required Layers 1/2; change-gated Layer 3
```

## Motivation

Current validation has verified gaps:

- **Divergent catalogue implementations.** The `apps` chart, `hack/ci` scripts (`validate-helm.sh`, `validate-e2e-contract.sh`, `validate-ci-images.sh`, `test-vector-config.py`) and Astrarium's `[catalog]` adapter each resolve applications, ApplicationSets, namespaces and values differently. The adapter rejects wildcard namespaces and falls back to the first project destination; the chart defaults a missing destination to the app name. Its private types omit chart-wide keys (`repository`, `argocdNamespace`, `argoCDApplication`, `spec`) and chart fields (`finalizers`, retry blocks, project pass-throughs, ApplicationSet source options), and convert only the 17 e2e entries, not all 34 catalogue entries.
- **Ambient state and repeated work.** `validate-helm.sh`/`validate-chart-cases.sh` register `ci-N`/`case-N` repos in ambient Helm config; the Vector workflow registers repos in `~/.config/helm`; `mise.toml` locks Helm tasks because that config is shared. Each script copies charts and reruns `helm dependency build`, rendering the same charts repeatedly.
- **Weak static checks.** `kubeconform` always uses `-strict -ignore-missing-schemas`; no CR schemas ship, so `Application`, `AppProject`, `Certificate`, `ServiceMonitor`, `PrometheusRule` and `SealedSecret` bypass validation. `test-vector-config.py` substring-matches raw Helm template text (`.Values.grafana`, `orgId: {{ $orgId }}`), and `validate-dashboards.py` regex-parses `grafana/templates/configmap.datasources.yaml`. `promtool` never runs offline; PrometheusRules and the `monitoring/prometheus/rules/README.md` annotation contract are unchecked.
- **Probe and coverage gaps.** `validate-e2e-contract.sh` visits 17 entries but matches only six e2e application entries (five chart directories: `vector-agent`/`vector-aggregator` share `vector`); it skips Kustomize `mosquitto`, passes vacuously when no probe renders, and checks only `containers[0]`. Probe RBAC, `spec.selector`, BusyBox script rules, `values.schema.json` on new charts (`apps` has none), AppProject allowlists (`validate-app-of-apps.sh` checks only `Application/apps`) and namespace completeness (`rwx` is hardcoded in `apps/templates/namespaces.yaml`) are review-only. `ApplyOptions::dry_run()` exists and is tested but has no production caller; `[render].dry_run` only runs local `helm template`. Static jobs skip unreferenced `values-kind.yaml` files.
- **Tooling drift.** Two yamllint configs exist (`.yamllint.yaml`, `hack/ci/yamllint.yaml`); `kubectl` and `yamllint` are installed outside mise (`azure/setup-kubectl`, `pipx`, manual steps); `validate-kustomize.sh` uses `kubectl kustomize` although mise pins `kustomize`; local `validate:vendored` uses `cargo run ... revendor` while CI uses the newest attested release.

## Goals and non-goals

- **Goals:** one full-catalogue chart-values model; one render per catalogue/repository profile with isolated Helm state; coverage of all 34 entries, 26 charts, 24 Kustomizations; native tools plus typed policies; required Layer 2 via `ApplyOptions::dry_run()`; hermetic mise-pinned tools, no bespoke repository Python validators or PyYAML; source-built validators for PR checks; required checks without `paths:` filters.
- **Non-goals:** replacing Astrarium Layer 3 pod-booting e2e, probes, Argo CD waits or upgrades; enabling ApplicationSet controllers without an e2e test; adding CLIs to Astrarium (still `helm`, `kustomize`, `kind`); making `repo-check` a generic product or test DSL; replacing `revendor check`; changing what `apps` renders; running controllers, webhooks, workloads or probes in dry-run.

## Relationship to RFDs and open PRs

RFD 0003/0004/0005 receive focused amendments or forward links; published RFD history is never silently rewritten.

| RFD | Relationship |
| --- | --- |
| **0002** | G1 keeps generic crates free of repository policies/paths, so `repo-check` is top-level. G8 restricts the Astrarium binary, not the validation binary. N6 keeps e2e in Astrarium. |
| **0003** | Amends catalogue/selection contract for this repository: `[catalog].e2e_file = "tests/e2e.yaml"` relative to each `source.path` replaces central `[catalog].e2e = "hack/e2e/apps.yaml"`; legacy central `e2e` stays supported for other repositories (mutually exclusive). Adds `[catalog]` repos/defaults, moves shared inputs to `e2e/`, separates full-catalogue chart model from per-app e2e files, and selects affected app(s) via `source.path` when `<app>/tests/e2e.yaml` changes without treating `apps/values.yaml` as changed. |
| **0004** | Planned in-run pre-Application server-side gate is still unwired: `astrarium-runtime` applies Namespaces/AppProjects/Applications with `ApplyOptions::default()`, and `[render].dry_run` gates only local templating. Layer 2 complements it using shared `ApplyOptions::dry_run()` helpers; the in-run Layer 3 gate remains planned for per-run CRD availability/admission after prerequisites sync. RFD 0004 also packages Helm charts, so upgrade is Helm-only. |
| **0005** | Owns kind config, registry mirrors, host image pulls and Jaeger/telemetry. This RFD moves kind/Argo CD inputs to `e2e/`, pins explicit node images, moves host image preflight/pull into Astrarium via `reqwest`/`bollard`, and uses `--no-telemetry --trace-file` without Jaeger in CI. |
| **0006** | PR validation builds `repo-check`/`revendor` from source; release tags still publish attested binaries; `rust-release.yaml` builds with `--package "${PROJECT}"` so `repo-check` never enters release archives; Layer 3 app-only runs still use a release binary via `setup-release-binary`. |
| **0007** | `repo-check` follows workspace rules (`publish = false`, `foo.rs` + `foo/`, lints, fakes, CI-only cluster tests) and completes shell-validation and `hack/e2e` ownership migration. |
| **0009** | New/changed jobs follow the naming rules; ruleset cutover follows the sequencing below. |

**Open PR directions #705 (gating static validation on relevant changes), #706 (semantic catalog selection), #707 (repository change scopes):** compatible and independent; `repo-check` can emit per-entry results for those scopes. Because Layers 1/2 cover every entry/chart/Kustomization, required checks use no `paths:` filters; gating remains appropriate for heavy Layer 3 pod-booting e2e.

## Architecture and crate placement

`repo-check` lives at `astrarium/crates/repo-check/` as a binary crate with `publish = false` at the top of the workspace dependency DAG. No generic crate depends on it; repository paths, fixtures and policies stay in `repo-check`.

| Shared crate | Reuse / addition |
| --- | --- |
| `astrarium-render` | `HelmHome`, `RetryPolicy`, chart copy/metadata, `merged_values`; add raw `TemplateRenderer` that renders profiles without packaging. |
| `astrarium-kube` | `KubeClient`/`KubeApi`, dynamic discovery/apply, `ApplyOptions::dry_run()`, kind lifecycle; no `kubectl`. |
| `astrarium-toolchain` | Command execution, timeouts, redaction; add constructor for tool-less `CommandSpec { tool: None, .. }`. `Tool` stays `Helm \| Kustomize \| Kind`. |
| `astrarium-suite` | Public full-catalogue chart-values model/reader for all 34 entries and chart fields (no test metadata), plus separate `E2eFile` type/reader, `[catalog].e2e_file`/legacy `e2e`, repos/defaults; `schemars` generation of both schemas. |
| `rust-release.yaml` | Build with `cargo build --locked --release --target "${TARGET}" --package "${PROJECT}"`; workspace CI tests/builds all members including `repo-check`. |

**Binary provenance.** Required PR jobs build `repo-check` and `revendor` from workspace source. `setup-release-binary` remains the release lifecycle for tag-published Astrarium/Revendor binaries: resolve version, download, verify checksum and `gh attestation verify`, cache; Layer 3 app-only e2e jobs and scheduled Revendor updates may consume those releases. `repo-check` is never released or cached as an artifact.

## Layer 1: offline checks

`repo-check check` replaces `lint:yaml`, manifest `validate:*`, dashboard and Vector checks. It renders once per profile, runs native tools, and evaluates typed policies without a cluster, Python validators, PyYAML, `yq` or `jq`.

| Profile | Inputs |
| --- | --- |
| `prod` | Helm: chart defaults plus production `valueFiles`; Kustomize: `kustomize build <source.path>`. |
| `kind` | Helm: `common_values`, production `valueFiles`, then `<chart>/values-kind.yaml`; Kustomize: `kustomize build <source.path>/overlays/kind` when present, else `kustomize build <source.path>`. Helm-only values layers (`e2e/values-common.yaml`, production `valueFiles`, `<chart>/values-kind.yaml`) do not apply to Kustomize. |
| `upgrade-from` | Helm only: `kind` inputs plus `upgrade.from_values` baselines. Rejected for Kustomize. |
| Repository charts | Every tracked `Chart.yaml` directory (26 today, including undeployed `kanidm`, `ser2net`, `zigbee2mqtt`, `apps`, wrapper charts). |
| Repository Kustomizations | Every tracked `kustomization.yaml` (24 today, including `argo-cd/base`, `argo-cd/overlays/production`, `e2e/argocd` formerly `hack/e2e/argocd`, `monitoring/prometheus/rules`). |
| Chart cases | `<chart>/tests/cases.yaml` `render` entries and `mustFail` cases. |
| E2e metadata | All `*/tests/e2e.yaml` files including dormant ones; not a Helm values profile. |

One temporary `HelmHome` per invocation registers repos once and reuses one dependency build per chart copy with `RetryPolicy`. Values merge through `astrarium-render` as JSON `-f` files, never `--set`; chart cases use structured `values` mappings serialized to JSON. Render namespace defaults to app destination (or `[render].namespace`). `helm lint --strict` runs for normal charts; wrapper charts with no `templates/` skip strict lint but still render/validate. Kustomize builds use mise-pinned `kustomize`.

| Check | Behavior |
| --- | --- |
| Native validators | `helm lint`/render, `kustomize build`, `kubeconform -strict` for available schemas (missing CR schemas are not a pass; Layer 2 validates them), `yamllint` with one root `.yamllint.yaml`, `vector validate --no-environment --deny-warnings` + `vector test`/VRL fixtures in `vector/tests/`, `promtool check rules`/`promtool test rules` with colocated fixtures. |
| Repository policy | All 34 entries (27 applications + 7 ApplicationSet elements), all 26 charts and all 24 Kustomizations are linted/rendered/validated. Undeployed charts/Kustomizations need no catalogue Application and are excluded only from application destination/project policies and Layer 3. |
| Root app-of-apps policy | Replaces `validate-app-of-apps.sh`: `argo-cd/overlays/production` renders `Application/apps` with `ServerSideApply=true` and `ServerSideDiff=true`; `apps` renders `Application/argo-cd` with `ApplyOutOfSyncOnly=true`, `ServerSideApply=true`, `ClientSideApplyMigration=false`, `automated.prune=false`, `automated.selfHeal=true`. |
| Dashboards / Vector / rules | Dashboards checked against the Grafana chart's rendered datasource ConfigMap. Vector ConfigMaps parsed as YAML; pipeline/security/headroom/Quickwit/Traefik assertions become typed checks or `vector test` fixtures. PrometheusRules carry documented annotations/dashboard references and pass `promtool`. |
| Tooling | No bespoke repository Python validators or PyYAML; `yamllint` comes from mise's PyPI backend (mise-managed Python/uv), `promtool` from mise's `aqua:prometheus/prometheus`. |

## Layer 2: `repo-check dry-run`

Layer 2 server-side dry-runs every Layer 1 render: all 34 catalogue profiles (`prod`, `kind`, declared `upgrade-from`) plus repository chart/Kustomization outputs, including `apps` and `argo-cd/overlays/production`.

1. Create disposable single-node kind cluster `astrarium-check` via `astrarium-kube` (owned `astrarium-*` name; stale owned cluster removed) using the explicit node image in `e2e/kind.yaml`; no workload images or registry credentials.
2. Apply all rendered CRDs (vendored Argo CD/operator included) with server-side apply and wait for Established; apply rendered `Namespace` objects for real with catalogue/app labels (including app-rendered `cnpg-system`; built-in `kube-system` exists). No operator webhook configurations, Deployments or controllers.
3. Resolve plural names/scopes via API discovery; namespaced objects without `metadata.namespace` default to the app destination (or render override), cluster-scoped objects carry none.
4. Server-side apply each object with `ApplyOptions::dry_run()` and strict validation: API-server CRD OpenAPI validation, defaulting and admission instead of hand-written OpenAPI-to-JSON-Schema conversion. Unknown GVKs or missing CRDs fail.
5. Report failures with profile, target, group/version/kind, namespace and name; collect all failures and exit nonzero. Delete cluster on success, keep on failure. No Argo CD controllers, pods, probes or upgrades run here; those are Layer 3.

## Layer 3: Astrarium e2e

Astrarium remains the pod-booting runner for the 17-entry suite (all current entries are direct applications) and keeps its three host CLIs (`helm`, `kustomize`, `kind`). Shared inputs move from `hack/e2e/` to `e2e/`: `kind.yaml` with explicit `# renovate: datasource=docker depName=kindest/node`-annotated `image:`, headless `argocd/` overlay (ApplicationSet controller stays scaled to zero; deferred until an ApplicationSet app and test join Layer 3), `values-common.yaml` (`global.e2e`), and generated `schema.json`.

Image preflight (registry checks via `reqwest` with existing mirror/auth config) and host pre-pull (prefixed pull/retag via `bollard`) become internal Astrarium operations replacing `validate-ci-images.sh` and `prepare-ci-images.sh`. CI trace runs use `--no-telemetry --trace-file diagnostics/...json` (OTLP JSON file exporter, no Jaeger compose steps).

## Data ownership, schemas and selection

| Owner | Location | Contract |
| --- | --- | --- |
| Production values | `apps/values.yaml` | Production-only; no `e2e` fields. `apps/values.schema.json` contains only chart values, no test metadata. |
| Per-app e2e metadata | `<source.path>/tests/e2e.yaml` | Top-level `applications:` map keyed by Application name; uniform single- and multi-instance charts. `vector-agent`/`vector-aggregator` share `vector/tests/e2e.yaml`; ApplicationSet elements are keyed by element/Application name with no ApplicationSet-level inheritance. Next to chart values files, app kind overlay or future `tests/cases.yaml`/fixtures as applicable. |
| Suite-wide inputs | `e2e/` | `kind.yaml`, `argocd/`, `values-common.yaml`, generated `schema.json`. |
| Shared defaults/repos | `astrarium.toml` | `[catalog]` has `apps = "apps/values.yaml"`, `e2e_file = "tests/e2e.yaml"` (relative to each `source.path`), `common_values = "e2e/values-common.yaml"`; central `[catalog.defaults.upgrade]`, `[[catalog.helm_repositories]]`. Legacy central `[catalog].e2e` remains supported for other repositories, mutually exclusive with `e2e_file`. |

### E2e file validation

- Presence of a key opts the app into Layer 3; missing file or key is opt-out. `probe: true` is explicit.
- Keys must match Applications whose `source.path` is that directory; orphan/typo keys, duplicate keys and duplicate entries fail. Dormant/disabled apps such as `zigbee2mqtt` keep a valid dormant file: unreferenced directories are validated schema-only, keys ignored until re-enabled.
- `requires` targets must be opted-in. `from_values` resolves relative to the chart directory. `upgrade`/`upgrade.from_values` is Helm-only: Astrarium runtime rejects non-Helm upgrades and RFD 0004 packages Helm charts; Layer 1/e2e validation rejects a Kustomize app with an `upgrade` block until a Kustomize mechanism exists (negative test).
- `extra_manifests` is retained compatible metadata modeled in strict `E2eFile`/`E2eApp` schema, validated as repo-root-relative non-escaping paths. `agentgateway.extra_manifests` (`argo-cd/overlays/production/manifests/repository.cr-agentgateway-dev.yaml`) moves to `agentgateway/tests/e2e.yaml`. Astrarium runtime currently retains/ignores it with no behavior change; runtime consumption is deferred.
- `repo-check` validates all `*/tests/e2e.yaml` including dormant files: schema and keys for referenced directories, schema-only for unreferenced ones.

### Generated schemas and magic comments

- Both schemas are generated with `schemars::generate::SchemaSettings::draft2020_12()` as **JSON Schema 2020-12**, `$schema: https://json-schema.org/draft/2020-12/schema`. Helm 4 validates the `apps` values schema.
- `apps/values.schema.json` validates chart values only and excludes test metadata. The chart-values model covers chart-wide keys (`repository`, `argocdNamespace`, `argoCDApplication`, `spec`); projects (destinations, sourceRepos, whitelist/blacklist entries including optional `name`, `finalizers`/`useDefaultFinalizers`, pass-through `orphanedResources`/`roles`/`syncWindows`/`permitOnlyProjectScopedClusters`/`sourceNamespaces`); applications (`finalizers`, `useDefaultFinalizers`, `useDefaultSyncPolicy`, `source`/`sources`, Helm values, `syncPolicy` automated/syncOptions/retry, annotations); ApplicationSets (metadata, annotations, `preserveResourcesOnDeletion`, source `repoURL`/`path`/`targetRevision`/non-`helm` pass-through with `helm.valueFiles` generated from element `valueFile` and `source.helm` rejected, elements with `project` overriding ApplicationSet `project`, `namespace` defaulting to element name, required `valueFile`, and `syncPolicy`); and namespace labels. Structural objects use `additionalProperties: false` (`deny_unknown_fields`); explicit pass-through maps/subtrees and label/annotation maps allow extra properties. `apps/values.yaml` starts with `# yaml-language-server: $schema=./values.schema.json`; tests validate the real file, reject negative mutations (missing required key, bad type, unknown structural key), and check regeneration freshness.
- `e2e/schema.json` is generated from the `E2eFile` Rust type with strict `additionalProperties: false` (`deny_unknown_fields`) on structural objects (`E2eFile`, `applications` entries, `E2eApp` fields); explicit open map/pass-through fields (labels, annotations, resources, extra paths) may allow extra properties as needed. Unknown metadata fields/typos fail, including schema-only validation of dormant unreferenced files. Every `tests/e2e.yaml` starts with a relative magic comment, e.g. `# yaml-language-server: $schema=../../e2e/schema.json` for app-level directories and `# yaml-language-server: $schema=../../../e2e/schema.json` for nested `monitoring/cluster-exporters/tests/e2e.yaml`.
- Freshness (`repo-check schema --check` plus Rust tests) and negative-mutation tests cover missing required keys, bad types, unknown structural fields, an unknown field in a dormant file, orphan/duplicate keys, `requires` outside the suite, and Kustomize `upgrade` blocks.

**Selection.** Edits under `<source.path>/tests/e2e.yaml` stay inside the app source path, so `astrarium plan` selects the owning app(s) by path without treating `apps/values.yaml` as changed; editing `vector/tests/e2e.yaml` selects both vector apps (expected). Shared `e2e/` inputs select all apps; production catalogue edits follow RFD 0003.

## Probe contract

Probe policy is opt-in via explicit `probe: true`. Current `hack/e2e/apps.yaml` has no `probe` fields; migration must add `probe: true` to the **six** probe-bearing entries: Helm `grafana`, `magistr`, `spegel`, `stalwart`, `vector-agent`, and Kustomize `mosquitto`. `vector-aggregator` remains an e2e entry without `probe: true` (`vector/tests/e2e.yaml` still contains both keys, only `vector-agent` opts in); an aggregator probe requires adding an actual probe Job to the chart first.

- **Profile scope.** In `kind` (e2e-enabled), each `probe: true` entry must render at least one probe Job. `prod` and `upgrade-from` baselines may legitimately render zero (Helm probes gate on `.Values.e2e.enabled: false` in prod; Kustomize probes exist only when the kind overlay adds them). Any Job labeled `app.kubernetes.io/component: e2e-probe` rendered in any profile must satisfy the contract.
- **Labels and security.** Job-level `metadata.labels` include `app.kubernetes.io/component: e2e-probe` and `metadata.labels["e2e.uplink.io/app"] == <Application name>`. Every container/init container is checked for the restricted security context, mounted service-account-token rule, bounded `activeDeadlineSeconds`, no `spec.selector`, and probe RBAC rendered as normal resources rather than hooks.
- **Hook forms.** Validation accepts both renderer-appropriate forms or normalized equivalents: Helm `helm.sh/hook: post-install,post-upgrade` and `helm.sh/hook-delete-policy: before-hook-creation,hook-succeeded`; Kustomize Argo CD hooks as in `mosquitto/overlays/kind/job.yaml`, `argocd.argoproj.io/hook: PostSync` and `argocd.argoproj.io/hook-delete-policy: BeforeHookCreation,HookSucceeded`.
- **Migration and expected set.** Add `probe: true` to the six entries above; add missing Job-level `metadata.labels` (`e2e.uplink.io/app: mosquitto`, `app.kubernetes.io/component: e2e-probe`) to `mosquitto/overlays/kind/job.yaml` and `probe: true` to `mosquitto/tests/e2e.yaml`; any other Kustomize overlay probe-bearing app gets the same labels/flag. A validation test asserts the expected six-entry probe-bearing set is opted in, so no probe-bearing chart is silently unchecked.

## Namespace and policy exemptions

- Every rendered object's group/kind/namespace must be allowed by its AppProject whitelist/blacklist (including chart defaults).
- Every application/project destination namespace must be declared in `namespaces:` with production labels, or be an explicit commented policy exemption: built-in pre-existing `kube-system` (used by `sealed-secrets` and the `cert-manager` project; never managed by `apps`) or app-rendered `cnpg-system` (rendered by `cloudnative-pg` manifests). Exemptions are not a wildcard; adding them to `namespaces:` would duplicate/claim ownership and change the rendered chart. `rwx` is not exempt and moves into `namespaces:` with identical metadata.
- `rwx` migration uses a semantic golden diff: parsed, normalized Kubernetes objects must be identical before/after, ignoring `# Source:` comments, document order and scalar quoting (`rwx` vs `"rwx"`); object fields must match.
- Pod templates in restricted-labelled namespaces satisfy the restricted profile; privileged exceptions stay explicit in `namespaces:` labels.

## Migration phases

1. **RFD:** land this document; no code change is required by the RFD itself.
2. **Tooling hermeticity:** pin `yamllint` (mise PyPI backend, mise-managed Python/uv) and `promtool` (`aqua:prometheus/prometheus`) in `mise.toml`, refresh `mise.lock`, use mise-pinned `kustomize`, drop `kubectl`, unify on `.yamllint.yaml`, remove `pipx`/PyYAML and workflow tool-version envs. Migrate `.github/workflows/revendor-updates.yaml` `component` job (installs `kubectl`/`pipx` yamllint, runs `mise run validate:kustomize`/`lint:yaml`) to build/run `repo-check` or a documented scoped invocation for updated components and drop its `kubectl`/`pipx` setup **before** old scripts/tasks are deleted.
3. **Model, schemas and relocation:** add full-catalogue chart model and `E2eFile`; generate 2020-12 schemas with `SchemaSettings::draft2020_12()`, strict structural rules, freshness and negative-mutation tests (including dormant unknown field); add `# yaml-language-server: $schema=...` magic comments to `apps/values.yaml` and every `tests/e2e.yaml`; implement `[catalog].e2e_file` (legacy `e2e` mutually exclusive), central defaults/repos, `astrarium.toml` update; migrate `hack/e2e/apps.yaml` to `<source.path>/tests/e2e.yaml`, including `agentgateway.extra_manifests`; add `probe: true` to the six entries and job-level labels/flag to `mosquitto/overlays/kind/job.yaml`/`mosquitto/tests/e2e.yaml` (and any other Kustomize probe app); move shared inputs to `e2e/`; move `rwx` after the semantic golden diff; add Renovate-annotated node images; update RFD 0003/0005 forward links/amendments.
4. **Layer 1:** add crate, tool-less `CommandSpec` constructor, `TemplateRenderer`, all catalogue/repository profiles, native tools, schemas, policies (root app-of-apps, namespace exemptions, probe contract both hook forms, kind-profile non-vacuity), expected six-entry probe-set test, and negative fixtures (dormant unknown field, orphan/duplicate keys, Kustomize upgrade); run non-required until green.
5. **Layer 2:** implement `repo-check dry-run` over every Layer 1 render with `astrarium-check`; non-required until green on a PR head.
6. **Required-check cutover:** add new check names to the `PR before merge` ruleset only after green on a PR head; remove old required names before deleting their jobs so none is pending. Confirm `revendor-updates.yaml` validates via `repo-check` with no `kubectl`/`pipx`, then delete old validation jobs, `validate-vector-config.yaml` and `hack/ci` scripts; update tasks/docs.
7. **E2E cleanup/release sequencing:** land Astrarium image preflight/host pre-pull, release a version containing it, verify the e2e workflow with the released binary, switch traces to `--no-telemetry --trace-file`, drop Jaeger compose steps, then delete old image scripts/references. Wire the shared `ApplyOptions::dry_run()` helper into `astrarium-runtime` as the planned RFD 0004 in-run Layer 3 gate in a follow-up.
8. **Cleanup/follow-ups:** delete `hack/`, update `AGENTS.md`, chart READMEs and docs, and open a follow-up PR marking this RFD `committed`. Defer enabling the ApplicationSet controller until an ApplicationSet-based e2e app joins Layer 3 with its own test.

## Drawbacks and rejected alternatives

**Drawbacks**

- `repo-check` is a new binary to maintain; repository scope limits reuse by other repositories.
- Layer 2 makes Docker/kind a required-check dependency, adding runner time and kind/API-server flakiness; it validates schemas/admission without running operators or pods, complementing not replacing Layer 3.
- Chart-local metadata spreads declarations across directories and requires dormant-file and schema upkeep; migration needs a transition period and an Astrarium release before removing old image scripts.
- Translating Python assertions/Vector checks into typed policies/fixtures can lose coverage unless reviewed with golden fixtures; broader chart/Kustomization coverage can expose latent issues.

**Rejected alternatives**

| Alternative | Why rejected |
| --- | --- |
| Pure conftest/Rego + bash | Rego covers YAML policy, but typed catalogue loading, render-once isolated Helm state, schema generation and `ApplyOptions::dry_run()` remain; bash glue adds another runtime and recreates today's problems. |
| Off-the-shelf `ct` or `kube-score` | `ct` is changed-chart oriented and unaware of catalogue, profiles, AppProject/probe/chart-local e2e contracts; `kube-score` is a generic workload linter, not cross-resource policy or API-server dry-run. |
| Extend Astrarium directly | Violates RFD 0002 G1 (manifest-driven, not repository paths) and G8 (only `helm`, `kustomize`, `kind`) and couples CI releases to the e2e runner. |
| Python rewrite | Duplicates Rust catalogue/render semantics, adds bespoke validators/PyYAML/venv management, and cannot use `ApplyOptions::dry_run()`, `HelmHome` or the kube client. |
| Hand-written OpenAPI-to-JSON-Schema conversion | Duplicates API-server validation (structural schemas, defaulting, CEL) and drifts; real kind API-server dry-run is authoritative. |
| kuttl or Chainsaw instead of Astrarium | They test manifests but do not orchestrate Argo CD health, sync ordering, PostSync Helm hooks, chart repository, registry mirrors, diagnostics or upgrade probes. |
| Do nothing | Scripts keep drifting from Astrarium; CRs remain unvalidated, probe contracts stay partly vacuous, and the documented server gate stays unimplemented. |

## References and prior art

- RFDs 0002, 0003, 0004, 0005, 0006, 0007 and 0009 define the orchestrator, manifest/catalog/selection contract, server dry-run gate, cluster/registry/telemetry, CI/release, testing/structure and workflow naming extended here.
- [JSON Schema specification](https://json-schema.org/specification), [2020-12](https://json-schema.org/draft/2020-12), and [schemars `SchemaSettings::draft2020_12`](https://docs.rs/schemars/latest/schemars/generate/struct.SchemaSettings.html#method.draft2020_12).
- [kubeconform](https://github.com/yannh/kubeconform), Kubernetes OpenAPI schemas, `kubectl apply --dry-run=server`, and `kube-rs` `PatchParams::dry_run`.
- [Helm schema files](https://helm.sh/docs/topics/charts/#schema-files); [promtool unit testing](https://prometheus.io/docs/prometheus/latest/configuration/unit_testing_rules/); [Vector unit tests](https://vector.dev/docs/reference/configuration/unit-tests/).
- `chart-testing` (`ct`) and `kube-score` inform declarative chart cases; [kuttl](https://github.com/kudobuilder/kuttl) and [Chainsaw](https://kyverno.github.io/chainsaw/) are prior art for manifest-based Kubernetes tests.

## Open questions and future possibilities

- **Must answer before `published`:** is kind fast/reliable enough as a required check on every PR, including fork PRs without registry secrets? Confirm timeout budget on the pinned runner. Should `Validate vendored manifests` remain a separate required check or share the workflow?
- **Deferred:** exact CLI spelling for Astrarium image preflight/host pre-pull; whether `repo-check` emits annotations, SARIF or per-entry JSON for #705/#706/#707; forward-link/amendment wording in RFD 0003/0004/0005 and any `[render].dry_run` rename/split when the in-run gate lands.
- **Future:** per-entry local checks/CI annotations; more typed chart-convention policies; enable ApplicationSet controller with an ApplicationSet Layer 3 app/test; wire shared dry-run helper into `astrarium-runtime`; shared build/cache setup for `repo-check`/`revendor`/`astrarium` and merge-queue use if dry-run time grows.
