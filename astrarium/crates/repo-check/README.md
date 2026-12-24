# repo-check

`repo-check` is the unpublished, repository-specific offline validation tool for
this Kubernetes `GitOps` repository. It is a workspace member built from source
and is not included in Astrarium or Revendor release archives.

## Commands

```bash
repo-check check
repo-check check --only yaml,kustomize,helm
repo-check check --only helm --app stalwart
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

File discovery walks every non-ignored file in the repository, including
untracked files (unlike the old git-tracked CI scripts; for example an
untracked local chart checkout is discovered unless ignored). `.git`, `target`
and `.astrarium` are skipped.

- `yaml`: discovers non-ignored `*.yaml`/`*.yml` files, excludes Helm
  `templates/` and `charts/` directories and `.github/workflows/`, and runs
  `yamllint --no-warnings` from the repository root in batches of at most 8
  files with bounded concurrency so diagnostics from every batch are
  collected. `--path` and `--app` filters do not apply to this stage.
- `kustomize`: discovers every `kustomization.yaml`/`.yml`, builds each with
  `kustomize build`, and validates outputs with batched
  `kubeconform -strict -ignore-missing-schemas -cache <shared-temp-dir>` runs
  (no `-summary`, at most 8 files or 256 KiB per batch). Kustomize and Helm
  share one schema cache per check run.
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
  skipped by the Helm stage and validated by the `kustomize` stage; their local
  probe/e2e metadata is validated and attached for follow-up profile policies —
  lints each profile, and validates rendered manifests with the same batched
  cached `kubeconform` runner. `upgrade-from` renders merge inline
  `{"e2e":{"enabled":false}}` last (matching Astrarium's rollout baseline so
  probe Jobs disappear), and a `from_values` overlay that leaves the merged
  values unchanged from the current `kind` values is reported as a no-op
  finding.
- `checks` in CLI summaries counts planned/attempted targets, including
  profiles whose inputs failed early (for example a missing values file still
  counts all of its planned profiles), catalogue/validation findings, e2e
  metadata findings, unknown `--app` filter findings, and invalid or unmatched
  `--path` filter findings. Missing-tool preflight is the intentional exception:
  it reports `checks = 0` because the stage skipped its target loop without
  attempting any targets.

### Filters

`--app NAME` restricts catalogue application profiles and is validated against
the valid catalogue entries even when other entries failed validation; unknown
names are findings counted as checks.

`--path PATH` restricts Helm charts/catalogue sources and Kustomize build
targets (it does not apply to the `yaml` stage; a valid `--path` with
`--only yaml` is ignored, while invalid paths are still rejected). Filters are
lexically normalized relative to the repository root, so in-root `..` is
resolved (for example `monitoring/../grafana` selects `grafana`) and `.` selects
everything. Absolute or root-escaping paths are findings. When Helm or
Kustomize is selected, a normalized filter that matches no target across the
selected stages is also a finding, with filter findings counted as checks so
the run does not succeed with zero checks.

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

## Deferred

Typed cross-resource policies (AppProject/namespace exemptions, probe and Pod
Security contracts, dashboards, Vector/Prometheus rules), Kustomize catalogue
profile rendering/policies, chart cases, the cluster-backed `repo-check
dry-run` Layer 2, and CI/mise wiring replacing the existing `hack/ci` scripts
are follow-ups.
