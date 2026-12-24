# CI validation

These scripts back the GitHub Actions checks. They are deliberately runnable
locally so failures can be reproduced without pushing.

## Checks

| Script | What it validates |
| --- | --- |
| `lint-yaml.sh` | Plain YAML syntax and duplicate keys. Helm templates are excluded because they contain Go templating. |
| `validate-kustomize.sh` | Every `kustomization.yaml` builds, then kubeconform validates the rendered manifests. |
| `validate-app-of-apps.sh` | The root `apps` Application keeps `ServerSideApply=true` and `ServerSideDiff=true`, so Argo CD's controller-owned delete-hook finalizers stay out of the app-of-apps diff. |
| `validate-helm.sh` | Every chart builds its dependencies, lints, and renders with its default values; kubeconform validates the result. Every values file referenced by applications and applicationSets in `apps/values.yaml` is also rendered, and a missing referenced file fails the check. |
| `validate-chart-cases.sh` | Data-driven render and negative-render cases under `chart-cases/`. |
| `validate-e2e-contract.sh` | Helm apps opted in with `.applications.<name>.probe: true` in their source-relative `tests/e2e.yaml` have the standard probe labels, hooks, image, and restricted security context. Kustomize overlays such as `mosquitto/overlays/kind` follow the Argo CD hook/delete annotation and label contract checked by future repo-check policy. |
| `validate-ci-images.sh` | The kind node image, compose images, and rendered upgrade-app images exist in the prefixed registry. Uses `docker buildx imagetools inspect`. |
| `prepare-ci-images.sh` | Pulls host-side images through the prefixed registry and retags them with their original names for kind and compose. |
| `validate-dashboards.py` | Grafana dashboard JSON: declared datasource name/uid pairs, datasource references, variable convention, nested panel IDs, Quickwit query types, and removed panel types. |
| `validate:vendored` | Every vendored manifest matches its lock, its references, and its owned globs. Runs `revendor check`, which is offline. |

`kubeconform` runs with `-ignore-missing-schemas` because the repository
contains operator CRDs whose schemas are not published by Kubernetes. Known
core kinds are still validated strictly.

## Tool versions

`mise.toml` is the single source of truth for the CI tools; `mise.lock` pins
the download URL and checksum for each supported platform. The short names in
`[tools]`, and in the workflow `install_args`, resolve through `[tool_alias]`
where one is set, otherwise through mise's registry. Helm is a special case:
the alias keeps GitHub as the version source, and the archive comes from the
official `get.helm.sh` mirror. `yamllint` is installed from PyPI in a uv-managed
environment, so those jobs pin and install `python`, `uv` and `yamllint`
together; `mise.lock` also records the yamllint dependency sidecar.

After changing a tool, refresh the lockfile with `mise lock`; never edit
checksums by hand. The mise CLI version itself lives in the `version` input of
`jdx/mise-action` and in `renovate.json`'s `constraints.mise`, which Renovate
bumps as one group. `min_version` in `mise.toml` is a floor and must not exceed
that version.

Tasks are grouped by what they check. Run `mise tasks` to list the canonical
names and descriptions, or `mise run 'GROUP:*'` / `mise run --tag GROUP` to
select a group:

| Task | Runs |
| --- | --- |
| `mise run lint` | every `lint:*` task |
| `mise run lint:workflows` | `jactionlint` over the workflows and composite actions |
| `mise run lint:zizmor` | `zizmor .github` workflow security audit |
| `mise run lint:shell` | `shellcheck hack/ci/*.sh` |
| `mise run lint:yaml` | `lint-yaml.sh` |
| `mise run validate` | the manifest and chart validations below, except Vector |
| `mise run validate:kustomize` | `validate-kustomize.sh` |
| `mise run validate:app-of-apps` | `validate-app-of-apps.sh` |
| `mise run validate:helm` | `validate-helm.sh` for every chart |
| `mise run validate:helm spegel` | `validate-helm.sh` for one chart |
| `mise run validate:chart-cases` | `validate-chart-cases.sh` |
| `mise run validate:e2e-contract` | `validate-e2e-contract.sh` |
| `mise run validate:dashboards` | `validate-dashboards.py` |
| `mise run validate:vendored` | `revendor check`: vendored files, locks, references, and owned globs |
| `mise run validate:vector` | `test-vector-config.py`; see its prerequisites below |
| `mise run rust` | Astrarium and Revendor `rust:fmt`, `rust:clippy` and `rust:test` |
| `mise run check` | `lint` + `validate` + `rust` |
| `mise run check:all` | `check` + the opt-in Vector contract check |

## Application e2e tests

The Argo CD application tests are driven by Astrarium from chart-local
`tests/e2e.yaml` metadata under each Application's `source.path` in
[`apps/values.yaml`](../../apps/values.yaml); cluster-wide shared inputs live in
[`e2e/README.md`](../../e2e/README.md). The workflow runs only the applications
changed in a pull request, creates a throwaway kind cluster, and deploys them
through Argo CD using the normal `apps` chart and kind-specific values or
overlays. The `plan` job selects the app matrix and builds Astrarium itself when
Astrarium source/build inputs or the e2e workflow file changed. A change
limited to `.github/actions/setup-release-binary/` sets `smoke` instead of
`source` and uses the released binary so the changed action is exercised. A
source, workflow, or setup-action change with no selected apps falls back to
the `mosquitto` smoke app on same-repository pull requests and pushes; fork
pull requests skip the fallback. Each `app` job runs with
`--no-telemetry --trace-file` instead of starting Jaeger via compose. `E2E
required` aggregates the plan and matrix jobs; it always reports and is the
check to require in the ruleset.

`Astrarium Rust required` and `Revendor Rust required` do the same for the two
Rust workspaces. The Rust CI workflow is unconditional; each required job runs
a workspace action that skips the expensive steps when nothing relevant
changed, and still reports success for that case.

See [`astrarium/README.md`](../../astrarium/README.md) and
[`e2e/README.md`](../../e2e/README.md) for the flow, shared inputs, kind support
conventions, and how to add an app or a prerequisite.

## Local setup

Install the pinned tools with mise:

```bash
mise install --locked
```

Then run the checks from anywhere in the repository:

```bash
mise tasks                  # list tasks and descriptions
mise run lint               # all lint tasks
mise run validate           # all manifest/chart validations except Vector
mise run validate:helm      # every chart
mise run validate:helm spegel  # one chart, useful while iterating
mise run validate:vendored  # vendored manifests match their locks
mise run rust               # Astrarium and Revendor fmt, Clippy and tests
mise run check              # lint + validate + rust
```

`mise run validate:vector` runs `test-vector-config.py`; it needs PyYAML and
the Helm repositories from `astrarium.toml`'s `[catalog].helm_repositories`
registered first.
`mise run check:all` adds that opt-in check to `check`.

The image checks are not mise tasks because they need Docker and a prior login
to the registry:

```bash
./hack/ci/validate-ci-images.sh stalwart
./hack/ci/prepare-ci-images.sh
```

Set `REGISTRY` to override the default registry host.

## Workflows

Workflow display names are short title-case phrases that name the subject and
the action (`Rust CI`, `Validate Manifests`), and file names match in
lowercase kebab-case. Job display names are unique, sentence-case outcome
phrases because GitHub uses job names as status-check names. Matrix job IDs show
as `Matrix: <id>` on the run page, and a reusable workflow caller name becomes
the parent heading, so keep both readable in the nested run view. Renaming a
workflow file creates a new Actions entry and leaves the old one in the sidebar,
so rename a file only when the new name is worth that churn. See
[RFD 0009](../../astrarium/rfd/0009-github-actions-naming.md) for the full rules
and the current mapping.

CI sets `MISE_AUTO_INSTALL=false`, which disables mise's task, `mise exec`, and
shim auto-installs. Each job installs its own tools through `jdx/mise-action`,
which authenticates the install with `github.token`. Tasks invoke installed
tools directly rather than bare `mise exec`, which would resolve and install
every configured tool. If a task needs a new tool, add it to that job's
`install_args`. Later steps that need authenticated GitHub requests receive
`GITHUB_TOKEN`; mise does not read `GH_TOKEN`.

- `.github/workflows/rust-ci.yaml` runs formatting, Clippy, tests,
  documentation, and release builds for the Astrarium and Revendor workspaces.
  Its jobs publish the required checks `Astrarium Rust required` and `Revendor
  Rust required` and delegate change detection and checks to
  `.github/actions/rust-workspace-ci/action.yml` (`project` input); unrelated
  changes skip the expensive steps.
- `.github/workflows/astrarium-e2e.yaml` runs the changed-application e2e
  tests on kind through Astrarium in `plan`, `app` and `required` jobs; see
  [`astrarium/README.md`](../../astrarium/README.md) and
  [`e2e/`](../../e2e/). The authenticated `app` job is
  skipped for fork pull requests because repository secrets are not exposed
  there; the Renovate validator falls back to a direct public pull.
- `.github/workflows/rust-release.yaml` publishes the `astrarium` and `revendor`
  binaries for `astrarium-v*` and `revendor-v*` tags, deriving the project from
  the tag. It builds `x86_64` and `aarch64` `linux-gnu` and static `linux-musl`
  archives and verifies that the musl binaries have no dynamic interpreter. The
  publish job waits for the protected `release` environment and attests the
  archives and `SHA256SUMS` with `actions/attest-build-provenance`.
- `.github/workflows/container-images.yaml` builds, signs, and pins the ser2net
  image; `.github/workflows/container-images-release.yaml` runs it for
  `ser2net-*` tags.
- The `setup-release-binary` composite action takes a `binary` input
  (`astrarium` or `revendor`), resolves the latest release (or an explicit
  version), verifies the downloaded archive with `gh attestation verify`, and
  caches the binary. It always verifies the checksum and attestation; do not
  add an opt-out.
- `.github/workflows/revendor-updates.yaml` runs the scheduled vendored-manifest
  updater. It publishes pull requests with `REVENDOR_TOKEN`; without the secret,
  updates are validated but not published.
- `.github/workflows/validate-automation.yaml` runs `jactionlint` (the
  `correctness` profile), shellcheck, the Renovate config validator, and zizmor.
  Trusted runs pull the public `ghcr.io/renovatebot/renovate` digest through the
  prefixed `registry.rwx.im` cache; fork pull requests have no registry secrets
  and pull it directly, so the required check still runs.
- `.github/workflows/validate-manifests.yaml` runs the YAML, Kustomize,
  app-of-apps, Helm, chart-case, e2e-contract, dashboard JSON, and vendored
  manifest checks above. The vendored job resolves the newest published
  Revendor release and verifies its checksum and build provenance.
- Neither Astrarium nor Revendor has a version pin: their workflows resolve
  the newest attested release at run time.
- `.github/workflows/validate-vector-config.yaml` validates the Vector
  configuration contracts.

Rust jobs use the pinned `Swatinem/rust-cache`. It caches the Cargo registry and
dependency artifacts in each workspace target, prunes workspace crates,
incremental output and stale artifacts before saving, and sets
`CARGO_INCREMENTAL=0`. Each Rust job has its own pruned key
(`astrarium-ci`, `astrarium-e2e`, `revendor-ci`, `revendor-vendored`) because
jobs that build different profiles should not share one entry. Only `main`
saves; pull requests restore. The `jdx/mise-action` cache follows the same rule:
`cache_save` is enabled only on `main`. `cache-on-failure` is used only for
caches that contain one profile. The combined Astrarium and Revendor jobs leave it off:
a failed run could otherwise save an immutable debug-only cache before the
release build, and the next successful run could not replace it. Do not replace
this with a raw `actions/cache` of `target/`, which grows without pruning and
evicts more useful entries from the 10 GB repository cache.

The workflows use official `actions/*` actions, `jdx/mise-action`,
`Swatinem/rust-cache`, and the pinned `docker/login-action` used by the image
build. The e2e job pulls its host images through the configured registry proxy;
kind nodes pull workload images through the containerd mirror configuration.
The CLI tools, including zizmor, are installed by `jdx/mise-action` from
`mise.toml` and verified against `mise.lock`.

All actions are pinned to commit SHAs. Workflows use read-only `contents`
permissions, `persist-credentials: false`, per-workflow concurrency, and
explicit timeouts.

## References

- [Google Shell Style Guide](https://google.github.io/styleguide/shellguide.html)
- [ShellCheck](https://www.shellcheck.net/)
- [jactionlint](https://github.com/jdx/jactionlint)
- [zizmor](https://docs.zizmor.sh/)
- [mise](https://mise.jdx.dev/)
- [kubeconform](https://github.com/yannh/kubeconform)
- [Renovate regex managers](https://docs.renovatebot.com/modules/manager/regex/)
- [GitHub Actions security hardening](https://docs.github.com/en/actions/how-tos/secure-your-work)
- [Helm and Kustomize validation](https://runbook.academy/courses/git-cicd-gitops/lessons/git-cicd-gitops-lii-03-helm-and-kustomize-validation/)
- [chart-testing changed-chart detection](https://github.com/helm/chart-testing)
- [kind](https://kind.sigs.k8s.io/)
