---
authors: ["mkroman <173308+mkroman@users.noreply.github.com>"]
state: prediscussion
discussion: ""
labels: [software, ci, testing]
---

# RFD 0010: Repository CI validation

## Summary

Replace the bespoke `hack/ci/*.sh` and Python validation scripts with
`repo-check`, a repository-specific Rust binary and unpublished crate in the
Astrarium workspace. It loads manifests/catalogues through Astrarium's typed
serde models, renders each app/profile once with isolated Helm state, runs
native tools (`helm`, `kustomize`, `kubeconform`, `promtool`, `vector`,
`yamllint`), and applies typed cross-resource policies. Add a required
`repo-check dry-run` layer on a disposable kind cluster: it applies CRDs and Pod
Security-labelled Namespaces for real and server-side-applies every rendered
app through `ApplyOptions::dry_run()`.

Astrarium remains the pod-booting e2e runner. Shared e2e inputs move from
`hack/` to `e2e/`, per-app metadata moves into `apps/values.yaml`, and only the
heavy pod matrix is change-gated. Offline checks and dry-run cover all apps on
every PR, so required checks need no `paths:` filters.

## Motivation

Validation has three implementations of the same catalogue: the `apps` Helm
chart; `hack/ci` shell/Python scripts that re-read it with `yq`/`jq` and
reimplement app, ApplicationSet, namespace and values resolution
(`validate-helm.sh`, `validate-e2e-contract.sh`, `validate-ci-images.sh`,
`test-vector-config.py`); and Astrarium's typed `[catalog]` adapter. They already
differ: the adapter rejects wildcard namespaces and falls back to the project's
first destination, while the chart defaults a missing destination to the app
name.

The scripts leak state and repeat work: `validate-helm.sh` and
`validate-chart-cases.sh` register repos as `ci-N`/`case-N` in ambient Helm
config, the Vector workflow registers them in `~/.config/helm`, and `mise.toml`
locks Helm tasks because that config is shared. Each script copies charts and
reruns `helm dependency build`, and chart, contract, image and Vector checks
render the same charts again.

Static guarantees are weaker than documented:

- `kubeconform` always uses `-strict -ignore-missing-schemas`. No CR schemas
  ship, so CRs such as `Application`, `AppProject`, `Certificate`,
  `ServiceMonitor`, `PrometheusRule` and `SealedSecret` bypass validation.
- `test-vector-config.py` substring-matches raw Helm template text (for example
  `.Values.grafana` and a count of `orgId: {{ $orgId }}`);
  `validate-dashboards.py` regex-parses
  `grafana/templates/configmap.datasources.yaml` line by line.
- `promtool` never runs offline; PrometheusRules and the alert annotation
  contract in `monitoring/prometheus/rules/README.md` are unchecked.
- `validate-e2e-contract.sh` visits 17 e2e apps but matches only six charts
  with `e2e` and `values-kind.yaml` (`grafana`, `magistr`, `spegel`, `stalwart`,
  `vector-agent`, `vector-aggregator`; disabled `zigbee2mqtt` is not visited).
  It skips Kustomize apps including `mosquitto`'s probe Job, passes vacuously
  when a chart declaring `e2e` renders no probe, and checks only
  `containers[0]`.
- Documented contracts are mostly review rules: probe RBAC must not be hooks,
  probes must not set `spec.selector`, BusyBox script rules, declared
  destination namespaces (`rwx` is hardcoded in `apps/templates/namespaces.yaml`),
  and `values.schema.json` on new charts (the `apps` chart has none). AGENTS.md
  says CI server-side validation catches hand-written selectors, but
  `ApplyOptions::dry_run()` exists and is tested yet no production path calls
  it; `[render].dry_run` only runs local `helm template`. AppProject allowlists
  are not checked against rendered kinds, and e2e covers only the 17 apps in
  `hack/e2e/apps.yaml`.
- Static jobs do not render unreferenced `values-kind.yaml` files:
  `validate-helm.sh` renders defaults plus only files referenced by
  `apps/values.yaml`; kind profiles render only in the e2e contract check (six
  charts), the chart-case render list and Vector checks.

Tooling is not hermetic: two yamllint configs exist (root `.yamllint.yaml` and
`hack/ci/yamllint.yaml`); `kubectl` and `yamllint` are installed outside mise
(`azure/setup-kubectl`, `pipx` with workflow env versions, manual local steps);
`validate-kustomize.sh` uses `kubectl kustomize` although mise pins `kustomize`;
and local `mise run validate:vendored` runs `cargo run ... revendor` while CI
uses the newest attested release, so PR checks may not test the code under
review.

## Goals and non-goals

Goals: one catalogue/profile/render implementation shared with Astrarium; one
render per app/profile with isolated Helm state and all profiles validated;
native tools plus typed cross-resource policies; real Kubernetes validation of
CRs through a required kind-backed dry-run using `ApplyOptions::dry_run()`;
hermetic mise-pinned tools, no Python in validation, and local/CI parity by
building validators from source; required checks on every PR without `paths:`
filters.

Non-goals: replacing Astrarium's pod-booting e2e runner, probes, Argo CD waits
or upgrade tests; adding external CLIs to the Astrarium binary (still `helm`,
`kustomize`, `kind`); turning `repo-check` into a generic product or test DSL;
replacing `revendor check` or changing what the `apps` chart renders; running
controllers, webhooks, workloads or probes in the dry-run cluster.

## Relationship to other RFDs and open pull requests

- **RFD 0002 (G1, G8, N6).** G1 keeps generic crates free of repository policies
  and paths, so `repo-check` is a top-level crate. G8 restricts the Astrarium
  binary, not the validation binary. N6 keeps it a validator, not a test
  framework; e2e stays Astrarium.
- **RFD 0004.** Implements the server-side dry-run gate with
  `ApplyOptions::dry_run()`; `[render].dry_run` is only local templating.
- **RFD 0006.** Releases remain, but required PR validation builds `repo-check`
  and `revendor` from source; Astrarium e2e trace runs stop needing Jaeger.
- **RFD 0007.** `repo-check` follows workspace rules (`publish = false`,
  `foo.rs` + `foo/`, lints, fakes, cluster tests in CI) and completes the shell
  validation migration and `hack/e2e` cleanup.
- **RFD 0009.** New jobs follow its naming rules; the cutover sequences ruleset
  changes around required check names.
- **Open PR directions #705 (gating static validation on relevant changes),
  #706 (semantic catalog selection), #707 (repository change scopes).** This
  design is compatible and independent; `repo-check` can emit per-app results
  for those scopes. Offline and dry-run checks run on all apps every PR, so
  required checks will not use `paths:` filters; gating remains appropriate for
  heavy pod-booting e2e.

## Guide-level explanation

```bash
repo-check check            # offline validation, no cluster
repo-check dry-run          # kind-backed server-side dry-run
repo-check schema --check   # generated schema is fresh
```

`repo-check check` replaces `lint:yaml`, manifest `validate:*` checks, the
dashboard validator and the Vector check. It renders every app in `prod` and
`kind` profiles (and `upgrade-from` where declared) once, runs native tools and
typed policies, and needs no cluster, Python, `yq` or `jq`. `repo-check dry-run`
reuses those renders, creates a disposable kind cluster named `astrarium-check`,
applies CRDs/namespaces and server-side dry-runs every rendered app; it pulls no
workload images and needs no secrets, so fork PR checks can run it.

Chart cases move beside their chart; structured `values` mappings serialize to
JSON and pass with `-f`, not `--set` strings:

```yaml
# stalwart/tests/cases.yaml
chart: stalwart
commonValues: true
render: [values-kind.yaml, values-prod.yaml]
mustFail:
  - {name: rocksdb-without-persistence, values: {persistence: {enabled: false}}, match: "persistence.enabled must be true"}
```

Vector/Prometheus contracts become colocated fixtures: `vector/tests/*.yaml` for
`vector test`/VRL cases and `promtool test rules` beside the rules. Dashboards
are checked against the datasource ConfigMap rendered from the Grafana chart.

Shared e2e inputs move to `e2e/`: `kind.yaml` (explicit `kindest/node` image with
Renovate annotation), `argocd/` (headless overlay, ApplicationSet controller
enabled), `values-common.yaml` (`global.e2e` defaults). `hack/e2e/apps.yaml`
disappears; apps in `apps/values.yaml` with an `e2e:` block are in the suite,
with `requires`, resources, timeouts and `upgrade` beside the app.
`astrarium.toml` keeps `[catalog]` with `apps`/`common_values`, adds
`[[catalog.helm_repositories]]` and `[catalog.defaults.upgrade]`, and uses
`e2e/` paths. The `rwx` Namespace moves from `apps/templates/namespaces.yaml`
into `namespaces:`.

## Reference-level explanation

### Crate placement and shared libraries

Add `astrarium/crates/repo-check/` as a binary crate with `publish = false`, at
the top of the workspace DAG. Repository paths/policies stay in `repo-check`;
generic mechanics go in lower crates:

- `astrarium-render`: reuse `HelmHome`, `RetryPolicy`, chart copy/metadata and
  `merged_values`; add raw `TemplateRenderer` (renders profiles without
  packaging).
- `astrarium-kube`: reuse `KubeClient`/`KubeApi`, dynamic discovery/apply,
  `ApplyOptions::dry_run()` and kind lifecycle; no `kubectl`.
- `astrarium-toolchain`: reuse command execution, timeouts and redaction; add a
  constructor for tool-less `CommandSpec { tool: None, .. }` for validators.
  `Tool` stays `Helm | Kustomize | Kind`, keeping Astrarium's host surface.
- `astrarium-suite`: derive `JsonSchema` on catalogue serde types and expose
  schema generation; the catalog model gains typed app `e2e` metadata,
  `[[catalog.helm_repositories]]` and `[catalog.defaults.upgrade]`.
- `rust-release.yaml`: build with
  `cargo build --locked --release --target "${TARGET}" --package "${PROJECT}"`
  so `repo-check` never enters release archives; workspace CI already tests and
  builds all members.

### Render once per profile

`repo-check` loads the manifest once and resolves apps through the shared
catalogue conversion, separating production definitions from kind overrides:

| Profile | Inputs |
| --- | --- |
| `prod` | Chart defaults plus production `valueFiles`; production Kustomize source. |
| `kind` | `common_values`, production `valueFiles`, then `<chart>/values-kind.yaml` for Helm; `<app>/overlays/kind` for Kustomize. |
| `upgrade-from` | `kind` inputs plus `upgrade.from_values` baselines when declared. |
| chart cases | `<chart>/tests/cases.yaml` `render` entries and `mustFail` cases. |

One temporary `HelmHome` per invocation holds repository config/caches;
repositories register once and `helm dependency build` runs once per chart copy
with `RetryPolicy`, reused across profiles. Values merge through
`astrarium-render` and are written as JSON files passed with `-f`; no `--set`
strings. Render namespace defaults to the app destination namespace (or
`[render].namespace`). `helm lint --strict` runs for normal charts; wrapper
charts with no `templates/` skip strict lint while still rendering and
validating. Kustomize builds use the mise-pinned CLI.

### Native tools and typed policies

Offline checks run native tools over the renders: `helm lint`/render,
`kustomize build`, `kubeconform -strict` for kinds with available schemas
(missing CR schemas are not a pass; dry-run validates them), `yamllint` with one
root `.yamllint.yaml` (syntax and duplicate keys; templates/charts/workflows
excluded as today), `vector validate --no-environment --deny-warnings` plus
`vector test` and VRL fixtures in `vector/tests/`, and `promtool check rules`
and `promtool test rules` with colocated fixtures.

Typed policies consume parsed rendered documents, never raw template text:

- **Schema freshness.** `apps/values.schema.json` is generated by `schemars`
  from catalogue serde types; an integration test and `repo-check schema --check`
  fail when the committed file differs.
- **AppProject/namespace policy.** Every rendered object's group, kind and
  namespace is allowed by its AppProject whitelist/blacklist (including chart
  defaults); every destination namespace is declared in `namespaces:` with its
  production labels.
- **Probe contract.** Every probe Job in every profile, including Kustomize and
  all containers/init containers, has standard labels, hook annotations, delete
  policy, bounded `activeDeadlineSeconds`, restricted security context, mounted
  service-account-token rule, no `spec.selector` and non-hook probe RBAC; opting
  into e2e cannot pass vacuously with no probe Job.
- **Namespace/PSS and dashboards.** Pod templates in restricted namespaces
  satisfy the restricted profile (privileged exceptions stay explicit in
  `namespaces:`); dashboard JSON has stable `uid`, no `id`/`version`, uses
  `$datasource`, and matches datasource variables from the rendered Grafana
  ConfigMap in both profiles.
- **Vector/Quickwit and rules.** Rendered Vector ConfigMaps parse as YAML;
  pipeline, security, headroom, fixture and Quickwit/Traefik assertions become
  typed checks or `vector test` fixtures; rendered/platform PrometheusRules carry
  documented annotations and dashboard references and pass `promtool`.

No Python remains in validation or lint paths; no PyYAML or `pip` is needed in
CI.

### Layer 2: `repo-check dry-run`

`repo-check dry-run` server-side dry-runs every rendered app profile (`prod`,
`kind` and declared `upgrade-from` baselines):

1. Create a disposable single-node kind cluster named `astrarium-check` through
   `astrarium-kube` (an owned `astrarium-*` name, so cleanup cannot delete an
   unowned cluster; a stale owned cluster is removed), using the explicit node
   image from `e2e/kind.yaml`. No workload images or registry credentials needed.
2. Apply all rendered CRDs from the repository (vendored Argo CD and operator
   CRDs included) with server-side apply, wait for Established, then apply
   `Namespace` objects for real with catalogue Pod Security labels. Do not apply
   operator webhook configurations, Deployments or controllers; the dry-run
   needs schemas and namespace admission context, not running operators.
3. Resolve each object's plural name and scope through API discovery. Namespaced
   objects without `metadata.namespace` default to the app destination namespace
   (or render override); cluster-scoped objects carry no namespace.
4. Server-side apply every object with `ApplyOptions::dry_run()` and strict
   validation, using API-server CRD OpenAPI validation, defaulting and admission
   instead of hand-written OpenAPI-to-JSON-Schema conversion. Unknown GVKs or
   missing CRDs fail rather than being skipped.
5. Report failures with profile, app, group/version/kind, namespace and name,
   continue collecting failures, and exit nonzero. Delete the cluster on success;
   keep it on failure for inspection. The dry-run installs no Argo CD
   controllers, pods, probes or upgrade workloads; those remain Astrarium e2e.

### E2E input ownership and CI

Move shared inputs, not a runner, out of `hack/`: `hack/e2e/kind.yaml`,
`hack/e2e/argocd/` and `hack/e2e/values-common.yaml` move to `e2e/`;
`hack/e2e/apps.yaml` becomes inline `e2e:` blocks in `apps/values.yaml`. The
`rwx` Namespace moves into `namespaces:` and leaves
`apps/templates/namespaces.yaml` only after a golden-diff check proves
`helm template apps` is byte-identical before and after. The overlay removes the
patch scaling the ApplicationSet controller to zero. Each node in `e2e/kind.yaml`
declares an explicit `image:` with a preceding
`# renovate: datasource=docker depName=kindest/node` annotation, replacing
`hack/ci/kind-node-image.txt`.

Astrarium keeps its three host CLIs (`helm`, `kustomize`, `kind`). Image
preflight (registry checks via `reqwest` with existing mirror/auth config) and
host pre-pull (pull prefixed image and retag via `bollard`) become internal
Astrarium operations replacing `validate-ci-images.sh`/`prepare-ci-images.sh`.
CI trace runs use `--no-telemetry --trace-file diagnostics/...json`, writing OTLP
JSON without Jaeger.

The always-on `Validate Manifests` workflow hosts `repo-check`: jobs build it
from source and run `repo-check check` and `repo-check dry-run`; the vendored job
builds `revendor` from source for PR validation. `validate-vector-config.yaml`
is retired because its contracts run in `repo-check check`; job names follow RFD
0009 and stay unique.

### Migration phases

1. **RFD:** land this document; no code change is required by the RFD itself.
2. **Tooling hermeticity:** pin `yamllint` and `promtool` (or the Prometheus
   package providing it) in `mise.toml`, refresh `mise.lock`, use mise-pinned
   `kustomize`, drop `kubectl`, unify on `.yamllint.yaml`, and remove
   `pipx`/PyYAML and workflow tool-version env variables.
3. **E2E input relocation:** update catalog model/`astrarium.toml`, move inputs
   to `e2e/`, inline e2e metadata, move `rwx` after the golden diff, add
   Renovate-annotated node images, enable the ApplicationSet controller.
4. **`repo-check` layer 1:** add crate, tool-less constructor,
   `TemplateRenderer`, profiles, native tools, typed policies, schema freshness,
   chart cases, Vector and promtool fixtures; run non-required until green.
5. **`repo-check` layer 2:** implement `dry-run` with the owned `astrarium-check`
   cluster; keep non-required until green on a PR head.
6. **Required-check cutover:** add new check names to the `PR before merge`
   ruleset only after green on a PR head; remove old required check names before
   deleting their jobs so none is left pending. Then delete old validation jobs,
   `validate-vector-config.yaml` and `hack/ci` scripts; update tasks and docs.
7. **E2E cleanup/release sequencing:** land Astrarium image preflight/host
   pre-pull, release a version containing it, verify the e2e workflow with the
   released binary, switch traces to `--no-telemetry --trace-file`, drop Jaeger
   compose steps, then delete old image scripts and references.
8. **Cleanup:** delete `hack/`, update `AGENTS.md`, chart READMEs and docs, and
   open a follow-up PR marking this RFD `committed`.

## Drawbacks

- `repo-check` is a new binary to maintain; checks change through Rust review,
  and repository-specific scope means other repositories cannot reuse it.
- The dry-run makes Docker and kind a requirement of every PR, adding runner
  time and kind/API-server flakiness to a required check. It validates schemas
  and admission without running operators or pods, so it complements rather
  than replaces pod-booting e2e.
- Inlining e2e metadata couples the production catalogue to test metadata and
  requires schema/model upkeep; relocation also leaves a transition period and
  needs an Astrarium release before old image scripts can be deleted.
- Translating Python assertions and Vector checks into typed policies and
  fixtures can lose coverage unless each migrated contract is reviewed with
  golden fixtures.

## Rationale and alternatives

- **Pure conftest/Rego plus bash.** Rego handles rendered-YAML policy, but typed
  catalogue loading, render-once profiles with isolated Helm state, schema
  generation and `ApplyOptions::dry_run()` remain; bash glue recreates today's
  problems and adds another runtime. Rejected.
- **Off-the-shelf `ct` or `kube-score`.** `ct` is changed-chart oriented and
  unaware of the catalogue, profiles, AppProject permissions, probe contract or
  inline e2e metadata; `kube-score` is a generic workload linter, not a
  cross-resource policy tool, and neither performs API-server dry-run. Rejected.
- **Extend Astrarium directly.** Repository-specific validation would violate RFD
  0002 G1 (manifest-driven, not repository paths) and G8 (only `helm`,
  `kustomize`, `kind`), and tie CI releases to the e2e runner. A separate
  unpublished crate reuses libraries without changing Astrarium's surface.
  Rejected.
- **Rewrite the scripts in Python.** Duplicates catalogue/render semantics
  already in Rust, adds PyYAML/venv management, and cannot use
  `ApplyOptions::dry_run()`, `HelmHome` or the kube client. Rejected.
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

- RFDs 0002, 0004, 0006, 0007 and 0009 define the orchestrator, server dry-run
  gate, CI/release conventions, crate rules and workflow naming extended here.
- [kubeconform](https://github.com/yannh/kubeconform), Kubernetes OpenAPI
  schemas, `kubectl apply --dry-run=server` and `kube-rs`
  `PatchParams::dry_run` inform offline and server validation; [Helm schema
  files](https://helm.sh/docs/topics/charts/#schema-files) and
  [schemars](https://graham.cool/schemars/) inform schema generation;
  [promtool unit testing](https://prometheus.io/docs/prometheus/latest/configuration/unit_testing_rules/)
  and [Vector unit tests](https://vector.dev/docs/reference/vrl/tests/) provide
  native fixtures.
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
  whether `repo-check` emits annotations, SARIF or per-app JSON for #705/#706/#707.
- **Can be deferred:** whether dry-run validates the production `apps` chart's
  Argo CD resources (Applications, AppProjects, ApplicationSets).

## Future possibilities

- Use `repo-check` per-app/profile results for selective local checks and CI
  annotations without weakening required checks.
- Add typed policies for more chart conventions (template naming, Renovate
  annotations, image digests) as they become contracts.
- Optionally bootstrap only Argo CD CRDs in dry-run to validate the production
  app-of-apps chart without booting pods.
- Share workspace build/cache setup for `repo-check`, `revendor` and `astrarium`,
  and add `repo-check` to a merge queue if dry-run time grows.
