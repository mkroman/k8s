# repo-check

`repo-check` is the unpublished, repository-specific offline validation tool for
this Kubernetes `GitOps` repository. It is a workspace member built from source
and is not included in Astrarium or Revendor release archives.

## Commands

```bash
repo-check check
repo-check check --only yaml,kustomize,helm
repo-check check --only policies
repo-check check --only helm --app stalwart
repo-check check --only policies --app stalwart
repo-check check --only helm --path monitoring
repo-check check --only helm --path monitoring/../grafana
repo-check schema apps-values
repo-check schema apps-values --check
repo-check schema apps-values --write
repo-check schema e2e
repo-check schema e2e --check
repo-check schema e2e --write
```

Global `--root <DIR>` defaults to `.`. `check` exits non-zero when any stage
reports a finding.

## Implemented stages

`check` runs the selected stages in deterministic order `yaml`, `kustomize`,
`helm`, `policies`; selecting no `--only` (or `--only all`) runs all four.
`--only yaml,kustomize,helm` keeps the render-only behavior without policies.

`policies` consumes the rendered outputs produced by the `kustomize` and `helm`
stages. When `policies` is selected without those stages, the required render
stages still run as prerequisites with the active filters; their summaries are
annotated with `required by policies` and their checks/findings remain part of
the totals. `--only policies` therefore reports the prerequisite render
summaries plus the policies summary rather than rendering hidden state.

File discovery walks every non-ignored file in the repository, including
untracked files (unlike the old git-tracked CI scripts; for example an
untracked local chart checkout is discovered unless ignored). `.git`, `target`
and `.astrarium` are skipped.

- `yaml`: discovers non-ignored `*.yaml`/`*.yml` files, excludes Helm
  `templates/` and `charts/` directories and `.github/workflows/`, and runs
  `yamllint --no-warnings` from the repository root in batches of at most 8
  files with bounded concurrency so diagnostics from every batch are
  collected. `--path` and `--app` filters do not apply to this stage.
- `kustomize`: discovers every `kustomization.yaml`/`.yml`, builds each unique
  target directory once with `kustomize build`, and validates outputs with
  batched `kubeconform -strict -ignore-missing-schemas -cache <shared-temp-dir>`
  runs (no `-summary`, at most 8 files or 256 KiB per batch). Kustomize and Helm
  share one schema cache per check run. The same stage also emits profile
  `RenderedUnit`s for every selected Kustomize catalogue application:
  `prod` builds `<source.path>`; `kind` builds `<source.path>/overlays/kind`
  when that overlay exists (otherwise it reuses the source build). No Helm
  values layers apply to Kustomize. Build targets are deduplicated, so
  catalogue profiles and worktree Kustomizations that point at the same
  directory share one command; the stage exposes all profile outputs and all
  worktree Kustomization outputs to `policies`.
- `helm`: validates all chart-local e2e metadata under `<source>/<e2e_file>`
  using the strict public `E2eFile`/`E2eApp` types from `astrarium-suite`,
  including dormant `**/tests/e2e.yaml` files (schema-only, no orphan-key
  errors). Active files must key Applications that use the source directory;
  `extra_manifests` must be clean repository-relative paths, `requires` must
  reference opted-in apps, `upgrade.from_values` must be relative, normalized
  and present on disk even when the upgrade test is disabled,
  `upgrade.security_profile` must be `restricted` or `none`, an enabled upgrade
  requires at least one `from_values` file, and Kustomize apps may not declare
  upgrade blocks. Missing files or keys opt an application out. The same
  validation collects per-entry catalogue errors as findings while keeping
  valid catalogue entries for profiles, e2e checks and filters. Discovers
  repository charts while excluding `charts/` and `templates/` components, so
  unpacked dependency subcharts under `<parent>/charts/<sub>` are neither
  linted nor rendered standalone. Copies each repository chart once into an
  isolated temporary `HelmHome`, builds dependencies, registers configured and
  inferred Helm repositories at most once per shared renderer/Helm home,
  renders chart defaults and 27 Helm catalogue entries' profiles (`prod`,
  `kind`, and declared `upgrade-from`) — 7 Kustomize catalogue entries are
  skipped by the Helm stage and rendered by the `kustomize` stage; their local
  probe/e2e metadata is validated and attached for probe policies — lints each
  profile, and validates rendered manifests with the same batched cached
  `kubeconform` runner. `upgrade-from` renders merge inline
  `{"e2e":{"enabled":false}}` last (matching Astrarium's rollout baseline so
  probe Jobs disappear), and a `from_values` overlay that leaves the merged
  values unchanged from the current `kind` values is reported as a no-op
  finding. Successful Helm renders are exposed to `policies` as `RenderedUnit`s.
- `policies`: runs typed cross-resource policies over the rendered `apps`
  chart, `argo-cd/overlays/production`, every selected Helm/Kustomize catalogue
  profile, all worktree Kustomization outputs, and worktree CRD manifests.
  When active filters exclude the root manifests, minimal dedicated renders of
  the `apps` chart default profile and `argo-cd/overlays/production` are
  performed so root policies and the project model remain complete. See
  [Policies](#policies).

### Filters

`--app NAME` restricts catalogue application profiles and policies to matching
Application names and is validated against the valid catalogue entries even
when other entries failed validation; unknown names are findings counted as
checks.

`--path PATH` restricts Helm charts/catalogue sources, Kustomize build targets
(including catalogue profiles) and application-scoped policies to paths under
PATH (it does not apply to the `yaml` stage; a valid `--path` with `--only yaml`
is ignored, while invalid paths are still rejected). Filters are lexically
normalized relative to the repository root, so in-root `..` is resolved (for
example `monitoring/../grafana` selects `grafana`) and `.` selects everything.
Absolute or root-escaping paths are findings. When Helm or Kustomize is selected
(or run as a policies prerequisite), a normalized filter that matches no target
across the render stages is also a finding, with filter findings counted as
checks so the run does not succeed with zero checks.

Root/sync policies always check the rendered root `Application/apps` and
`Application/argo-cd`, and the general `syncPolicy` guard covers every
Application rendered by the `apps` chart/AppSets regardless of filters.
Filtered runs scope project admission, namespace declaration checks and probe
contract checks to selected Applications/entries; project destination checks
cover projects referenced by selected Applications when filters are active and
all rendered projects otherwise.

### Checks counts

Per-stage `checks` count planned/attempted targets, including profiles whose
inputs failed early (for example a missing values file still counts all of its
planned profiles), catalogue/validation findings, e2e metadata findings,
unknown `--app`, invalid `--path` and unmatched `--path` filter findings.
Missing-tool preflight is the intentional exception: it reports `checks = 0`
because the stage skipped its target loop without attempting any targets.

- `kustomize` checks count unique build targets (catalogue profile units reuse
  those builds), including profile targets added for selected catalogue apps.
- `policies` checks count attempted policy targets: root/sync applications,
  each selected Application admission check, each rendered profile object
  checked against AppProject resource rules, each destination namespace
  declaration check, each selected `probe: true` kind non-vacuity check, each
  probe Job contract check, and each associated probe RBAC/ServiceAccount
  normality check.
- Prerequisite render stages selected implicitly by `policies` contribute their
  normal checks; `Found ... across ... check(s)` is the sum of all reporting
  stages.

Batching limits diagnostics to keep within the toolchain's 40-line/16 KiB
error-output tail. A single rendered file containing many invalid resources can
still exceed that per-invocation tail; the shared schema cache avoids repeated
schema downloads.

The minimal `astrarium.toml` reader honours `[catalog].apps`,
`[catalog].e2e_file` (required when `[catalog]` is present; legacy central
`e2e` and conflicting `e2e`/`e2e_file` settings are rejected),
`[catalog].common_values`, `[[catalog.helm_repositories]]`, `[render].helm`
and `[render].namespace`; unknown fields and tables are ignored. Required
binaries are preflighted once per stage before target work starts.
`schema apps-values` checks `apps/values.schema.json`; `schema e2e` checks
`e2e/schema.json` against the suite's public `e2e_file_schema()`. Both schemas
are JSON Schema 2020-12 (`https://json-schema.org/draft/2020-12/schema`, using
`$defs`); `apps/values.yaml` and all `tests/e2e.yaml` files carry
`# yaml-language-server: $schema=...` magic comments, which are ordinary YAML
comments ignored by strict parsing and validation.

## Policies

Findings use the `policies` stage, include a stable `[rule-id]` in the message,
identify the application/profile or project in the subject, and include the
Kubernetes kind/name (and namespace when present) for rendered workload
objects. Findings are sorted deterministically and all failures are collected.

### AppProject admission

The policy builds the project model from rendered `AppProject` objects (`apps`
chart defaults and `argo-cd/overlays/production`), including template-
materialized defaults such as empty cluster whitelists and default namespace
blacklists. Applications come from rendered direct `Application` objects and
rendered `ApplicationSet` list generators expanded with their element values
(project/destination/source/helm values), covering all 34 catalogue
Applications plus `Application/argo-cd`; root `Application/apps` is handled as
the root app, not a workload app.

For each selected workload Application:

- `project-exists`: the referenced `AppProject` is rendered.
- `project-destination`: the destination namespace matches a project
  destination or `*`.
- `project-source-repo`: every source `repoURL` matches project `sourceRepos`
  or `*`.
- `project-resource`: every rendered object in the Application's `prod` and
  `kind` profiles is permitted by the project's resource whitelist/blacklist
  for its effective scope. Rendered whitelist entries are exclusive when
  present; blacklist entries deny matches; resource matchers support group,
  kind and optional name wildcards. Scope comes from a built-in cluster-scoped
  kind table, CRD `spec.scope` collected from rendered outputs and worktree
  YAML CRD manifests, and a curated fallback map for external CRDs (Argo CD,
  cert-manager, Sealed Secrets, 1Password, Traefik, Prometheus Operator, NFD,
  CloudNativePG, Gateway API, Longhorn). Unknown custom group/kind pairs fail
  closed with `custom-resource-scope`.

### Namespace declarations

Every selected Application destination and its referenced project destinations
(or all rendered project destinations in an unfiltered run) must be declared
in rendered `Namespace` objects: the `apps` chart namespaces,
`argo-cd/overlays/production`, or Namespaces rendered by an application's own
manifests (such as `cloudnative-pg` rendering `cnpg-system`). `kube-system` is
the explicit documented exemption (`EXEMPT_NAMESPACES` in
`src/policies/project.rs`): it exists in every cluster, is used by
`sealed-secrets` and the `cert-manager` project, and is never managed by the
`apps` chart. Missing declarations report `namespace-declared`; wildcard `*`
destinations are not treated as declarations.

### Root and sync policies

- `root-apps-sync-options`: root `Application/apps` rendered by
  `argo-cd/overlays/production` must set `syncOptions` `ServerSideApply=true`
  and `ServerSideDiff=true`.
- `root-argocd-sync-policy`: `Application/argo-cd` rendered by the `apps` chart
  must set `syncOptions` `ApplyOutOfSyncOnly=true`, `ServerSideApply=true`,
  `ClientSideApplyMigration=false`, `automated.prune=false` and
  `automated.selfHeal=true`.
- `sync-policy-automated`: Applications rendered by `apps`/AppSets that set a
  `syncPolicy` with `syncOptions` but no `automated` block are rejected because
  Argo CD replaces the entire `syncPolicy` wholesale (losing default automated
  sync).

### Probe contract

Chart-local e2e metadata (`<source>/<e2e_file>`) is loaded through the existing
catalog/e2e loader. `probe: true` explicitly opts in; the current six-entry set
is `grafana`, `magistr`, `mosquitto`, `spegel`, `stalwart`, `vector-agent`
(`vector-aggregator` is not opted in).

- `probe-scope`: each selected `probe: true` Application's `kind` profile must
  render at least one Job labeled
  `app.kubernetes.io/component: e2e-probe`. `prod` and `upgrade-from` may
  render zero; any probe Job in any profile is still contract-checked.
- `probe-job-label`, `probe-job-deadline`, `probe-job-selector`: every probe
  Job must carry `e2e.uplink.io/app: <Application name>` and
  `app.kubernetes.io/component: e2e-probe`, have `spec.activeDeadlineSeconds >
  0`, and omit `spec.selector`.
- `probe-job-hooks`: Helm Applications require
  `helm.sh/hook: post-install,post-upgrade` and
  `helm.sh/hook-delete-policy: before-hook-creation,hook-succeeded`; Kustomize
  Applications require `argocd.argoproj.io/hook: PostSync` and
  `argocd.argoproj.io/hook-delete-policy: BeforeHookCreation,HookSucceeded`
  (token order/whitespace tolerated, values verified as sets). Using the wrong
  renderer's hook annotations fails.
- `probe-automount-token`: the pod spec must carry an explicit boolean
  `automountServiceAccountToken` key (`true` only when the probe uses a service
  account).
- `probe-security-context`: every container and initContainer must effectively
  satisfy the restricted pod security profile: `runAsNonRoot: true` (pod-level
  or per-container), `allowPrivilegeEscalation: false`,
  `readOnlyRootFilesystem: true`, `capabilities.drop` containing `ALL`, and
  `seccompProfile.type: RuntimeDefault` (pod-level or per-container). All
  violations for a Job are aggregated in one finding.
- `probe-rbac-hook`: probe-related ServiceAccounts/RBAC render as normal
  resources, never hooks (no `helm.sh/hook` or `argocd.argoproj.io/hook`
  annotation). Association uses the probe labels
  (`app.kubernetes.io/component: e2e-probe` or `e2e.uplink.io/app`), the
  probe Jobs' `serviceAccountName`, RoleBinding/ClusterRoleBinding subjects
  referencing those ServiceAccounts, and their `roleRef` Role/ClusterRole.

## Deferred

Dashboard/Prometheus/Vector/Quickwit content policies, chart cases, the
cluster-backed `repo-check dry-run` Layer 2, and CI/mise wiring replacing the
existing `hack/ci` scripts are follow-ups.
