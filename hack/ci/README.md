# CI validation

These scripts back the GitHub Actions checks. They are deliberately runnable
locally so failures can be reproduced without pushing.

## Checks

| Script | What it validates |
| --- | --- |
| `lint-yaml.sh` | Plain YAML syntax and duplicate keys. Helm templates are excluded because they contain Go templating. |
| `validate-kustomize.sh` | Every `kustomization.yaml` builds, then kubeconform validates the rendered manifests. |
| `validate-app-of-apps.sh` | The root `apps` Application keeps `ServerSideApply=true` and `ServerSideDiff=true`, so Argo CD's controller-owned delete-hook finalizers stay out of the app-of-apps diff. |
| `validate-helm.sh` | Every chart builds its dependencies, lints, and renders; kubeconform validates the result. |
| `validate-chart-cases.sh` | Data-driven render and negative-render cases under `chart-cases/`. |
| `validate-e2e-contract.sh` | Every Helm app that exposes `e2e` has the standard probe labels, hooks, image, and restricted security context. |
| `validate-ci-images.sh` | The kind node image, compose images, and rendered upgrade-app images exist in the prefixed registry. Uses `docker buildx imagetools inspect`. |
| `prepare-ci-images.sh` | Pulls host-side images through the prefixed registry and retags them with their original names for kind and compose. |
| `validate-dashboards.py` | Grafana dashboard JSON: datasource references, variable convention, panel IDs, and removed panel types. |

`kubeconform` runs with `-ignore-missing-schemas` because the repository
contains operator CRDs whose schemas are not published by Kubernetes. Known
core kinds are still validated strictly.

## Tool versions

`mise.toml` is the single source of truth for the CI tools; `mise.lock` pins
the download URL and checksum for each supported platform. The short names in
`[tools]`, and in the workflow `install_args`, resolve through `[tool_alias]`
where one is set, otherwise through mise's registry. Helm is a special case:
the alias keeps GitHub as the version source, and the archive comes from the
official `get.helm.sh` mirror.

After changing a tool, refresh the lockfile with `mise lock`; never edit
checksums by hand. The mise CLI version itself lives in the `version` input of
`jdx/mise-action` and in `renovate.json`'s `constraints.mise`, which Renovate
bumps as one group. `min_version` in `mise.toml` is a floor and must not exceed
that version.

Tasks wrap the repository checks:

| Task | Runs |
| --- | --- |
| `mise run actionlint` | `jactionlint` over the workflows and composite actions |
| `mise run shellcheck` | `shellcheck hack/ci/*.sh` |
| `mise run lint-yaml` | `lint-yaml.sh` |
| `mise run kustomize` | `validate-kustomize.sh` |
| `mise run app-of-apps` | `validate-app-of-apps.sh` |
| `mise run helm` | `validate-helm.sh` for every chart |
| `mise run chart-cases` | `validate-chart-cases.sh` |
| `mise run e2e-contract` | `validate-e2e-contract.sh` |
| `mise run dashboards` | `validate-dashboards.py` |
| `mise run vector` | `test-vector-config.py`; see its prerequisites below |
| `mise run check` | the tasks above except `vector`, plus the Astrarium format, Clippy and test gates |

## Application e2e tests

The Argo CD application tests live in [`hack/e2e/`](../e2e/). The workflow runs
only the applications changed in a pull request, creates a throwaway kind
cluster, and deploys them through Argo CD using the normal `apps` chart and
kind-specific values or overlays.

See [`hack/e2e/README.md`](../e2e/README.md) for the flow, the kind support
conventions, and how to add an app or a prerequisite.

## Local setup

Install the pinned tools with mise:

```bash
mise install --locked
```

Also install `kubectl` (or use a standalone `kustomize`) and `yamllint` 1.38+;
mise does not manage them. Then run the checks from anywhere in the
repository:

```bash
mise run actionlint
mise run shellcheck
mise run lint-yaml
mise run kustomize
mise run app-of-apps
mise run helm            # every chart
mise run helm -- spegel  # one chart, useful while iterating
mise run chart-cases
mise run e2e-contract
mise run dashboards
mise run check
```

`mise run vector` runs `test-vector-config.py`; it needs PyYAML and the Helm
repositories from `hack/e2e/apps.yaml` registered first.

The image checks are not mise tasks because they need Docker and a prior login
to the registry:

```bash
./hack/ci/validate-ci-images.sh stalwart
./hack/ci/prepare-ci-images.sh
```

Set `REGISTRY` to override the default registry host.

## Workflows

- `.github/workflows/validate-manifests.yaml` runs the YAML, Kustomize, app-of-apps, and Helm checks above.
- `.github/workflows/validate-dashboards.yaml` runs the dashboard check when
  files under `grafana/dashboards/` or the validator change.
- `.github/workflows/lint-ci.yaml` runs `jactionlint` (the `correctness`
  profile), shellcheck, and zizmor.
- `.github/workflows/astrarium-e2e.yaml` runs the changed-application e2e
  tests on kind through Astrarium; see [`astrium/README.md`](../../astrium/README.md)
  and [`hack/e2e/README.md`](../e2e/README.md). The authenticated `run` job and
  the Renovate container job are skipped for fork pull requests because
  repository secrets are not exposed there.

The workflows use official `actions/*` and `azure/*` actions, `jdx/mise-action`,
the official zizmor action, and the pinned `docker/login-action` used by the
image build. The e2e job pulls its host images through the configured registry
proxy; kind nodes pull workload images through the containerd mirror
configuration. The CLI tools are installed by `jdx/mise-action` from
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
