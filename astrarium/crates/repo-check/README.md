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

- `yaml`: discovers non-ignored `*.yaml`/`*.yml` files, excludes Helm
  `templates/` and `charts/` directories and `.github/workflows/`, and runs
  `yamllint --no-warnings` from the repository root.
- `kustomize`: discovers every `kustomization.yaml`/`.yml`, builds each with
  `kustomize build`, and validates all outputs with
  `kubeconform -strict -ignore-missing-schemas -summary`.
- `helm`: validates all chart-local e2e metadata under `<source>/<e2e_file>`
  using the strict public `E2eFile`/`E2eApp` types from `astrarium-suite`,
  including dormant `**/tests/e2e.yaml` files (schema-only, no orphan-key
  errors). Active files must key Applications that use the source directory;
  `extra_manifests` must be clean repository-relative paths, `requires` must
  reference opted-in apps, `upgrade.from_values` must be relative and is
  normalized, and Kustomize apps may not declare upgrade blocks. Missing files
  or keys opt an application out. Copies each repository chart once into an
  isolated temporary `HelmHome`, builds dependencies, registers configured and
  inferred Helm repositories at most once per shared renderer/Helm home,
  renders chart defaults and 27 Helm catalogue entries' profiles (`prod`,
  `kind`, and declared `upgrade-from`) — 7 Kustomize catalogue entries are
  skipped by the Helm stage and validated by the `kustomize` stage; their local
  probe/e2e metadata is validated and attached for follow-up profile policies —
  lints each profile, and validates all rendered manifests with `kubeconform`.
- `checks` in CLI summaries counts planned/attempted targets, including
  profiles whose inputs failed early (for example a missing values file still
  counts all of its planned profiles), catalogue/validation findings, e2e
  metadata findings, and unknown `--app` filter findings. Missing-tool
  preflight is the intentional exception: it reports `checks = 0` because the
  stage skipped its target loop without attempting any targets.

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
