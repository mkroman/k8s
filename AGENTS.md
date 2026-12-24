# Agent notes

GitOps app-of-apps for a home-lab Kubernetes cluster managed by Argo CD.
Deeper docs: `hack/ci/README.md` (CI scripts, mise-managed tools),
`astrarium/README.md` (Astrarium e2e runner and shared `e2e/` inputs),
`revendor/README.md` (vendored manifests), `spegel/README.md` (containerd).

## How it is wired

- `argo-cd/overlays/production` (Kustomize, vendored `install-v*.yaml`)
  installs Argo CD plus the root `apps` Application.
- `apps/` is a Helm chart, and `apps/values.yaml` is the catalogue:
  - `projects`: AppProjects
  - `namespaces`: every Namespace, with Pod Security labels. Applications do
    not use `CreateNamespace`, so a new namespace must be added here.
  - `applications`: local apps
  - `applicationSets`: multi-instance charts, one element per Application.
    Element names are the Application names; renaming or removing an element
    deletes that Application and its resources.
- A chart directory with no `applications` or `applicationSets` entry is not
  deployed (for example `kanidm`, `flaresolverr`).
- AppProject defaults in `apps/templates/appproject.yaml`: if
  `clusterResourceWhitelist` is omitted it renders `[]`, so no cluster-scoped
  kinds are allowed. If neither namespace list is set, ResourceQuota,
  LimitRange and NetworkPolicy are denied. A `namespaceResourceWhitelist` is
  exclusive and must list every kind the app renders, including
  `bitnami.com/SealedSecret` and probe `batch/Job`. To opt out, set
  `namespaceResourceBlacklist: []`.
- Large-CRD apps need `ServerSideApply=true` in their `syncPolicy`.
- The root `apps` Application uses `ServerSideApply=true` and
  `ServerSideDiff=true`. Argo CD adds pre/post-delete finalizers to child
  Applications whose charts render delete hooks (currently NFD, Spegel and
  Longhorn). SSA keeps those controller-owned finalizers out of the
  app-of-apps diff. Do not remove these options; if client-side apply is ever
  restored, declare the matching `pre-delete-finalizer.*` or
  `post-delete-finalizer.*` entries in `apps/values.yaml` instead.

## Astrarium test orchestrator

- The generic e2e/test orchestrator is Astrarium. It lives in `astrarium/`;
  the binary is `astrarium`, the suite manifest is `astrarium.toml` at the
  repository root, and RFDs live in `astrarium/rfd/`.
- Rust 2024, Rust 1.100, workspace with `astrarium-suite`,
  `astrarium-selection`, `astrarium-toolchain`, `astrarium-render`,
  `astrarium-kube`, `astrarium-observability`, `astrarium-runtime` and
  `astrarium-test-support`. The pure suite model (manifest, semantic types,
  plan model, Kubernetes document splitting and the shared
  `Clock`/`Poll`/`BoxFuture` time primitives) lives in `astrarium-suite`;
  `astrarium-selection` owns the `gix`-backed change selection;
  `astrarium-toolchain` owns external command execution, credential redaction
  and host discovery; `astrarium-render` owns Helm/Kustomize rendering and the
  local chart repository; `astrarium-kube` owns the Kubernetes API client,
  probes, Argo CD resources and installation, and the kind cluster lifecycle;
  `astrarium-observability` owns diagnostics and telemetry;
  `astrarium-runtime` owns the run and upgrade orchestration. Each crate depends
  only on the layers below it, and `astrarium-kube` never depends on rendering.
  Run `cargo fmt --check`, `cargo clippy --locked --all-targets --all-features
  -- -D warnings`, and `cargo test --locked --all-features` before committing.
- The Rust binary may invoke only `helm`, `kustomize`, and `kind`. Do git
  operations with `gix`, Kubernetes with `kube`, HTTP with `reqwest`, and dates
  and times with `jiff`. Cold-image removal and node config checks use the
  Docker API through `bollard`, never the `docker` CLI. CI workflow scripts may
  use `gh`, `docker compose`, `tar`, `sha256sum`, etc.
- Native `astrarium.toml` mode remains supported. This repository opts into
  the typed, read-only `[catalog]` adapter for its existing app-of-apps
  catalogue (`apps/values.yaml` plus source-relative `tests/e2e.yaml` files
  selected by `[catalog].e2e_file`; a legacy central e2e file remains
  supported). The adapter imports projects, namespaces, applications,
  applicationSets and Helm repositories before normal validation; it does not
  use the production `apps` chart for deployment.
  A manifest must use either native tables or `[catalog]`, never both. Create
  Namespaces, AppProjects, and Applications directly from Rust.
- Keep the production `apps` chart as the app-of-apps source of truth for
  deployment. Do not use it as an e2e bootstrap.
- Jaeger is defined in `astrarium/compose.yaml` as an optional local UI. The
  e2e workflow runs Astrarium with `--no-telemetry --trace-file` and does not
  start compose or need an OTLP collector. Registry mirrors are the
  path-prefixed proxy entries in `astrarium.toml`; kind nodes authenticate via
  Astrarium's generated Docker config. Only endpoints that contain `{host}`
  need the host-address resolution.
- `astrarium run --trace-file <path>` writes OTLP JSON that Jaeger UI can load
  through Search -> Upload even with `--no-telemetry`. The e2e workflow uploads
  it as an `astrarium-<app>-trace` artifact; keep that path in failure
  diagnostics too.
- Use the Astrarium RFD process for architectural changes: `astrarium/rfd/`,
  states prediscussion/ideation/discussion/published/committed/abandoned,
  branch + PR discussion, `rfd/README.md` index, no direct pushes to main.
- Rust style: domain modules; use `foo.rs` + `foo/` for module roots and
  submodules, and never add `foo/mod.rs`; enforce with
  `clippy::mod_module_files` (the lint that bans `mod.rs`; do not confuse it
  with `self_named_module_files`, which does the opposite); no
  `utils`/`helpers`/`common`; newtypes for semantic strings; `thiserror` per
  module and `miette` at the CLI boundary; no `unwrap`/`expect` in production;
  `gix` in `spawn_blocking`; `tokio::JoinSet`/`CancellationToken` for
  concurrency.
- Prefer one inherent impl per type per module. Split a type's impl only for a
  real dependency, protocol or feature boundary, and make a method that does
  not use `self` a free function.
- CI/release: `rust-ci.yaml` runs both workspaces through the
  `rust-workspace-ci` composite action and publishes the `Astrarium Rust
  required` and `Revendor Rust required` checks. `rust-release.yaml` derives
  the project from the `astrarium-vX.Y.Z` or `revendor-vX.Y.Z` tag and
  uploads `linux-gnu` and static `linux-musl` binaries to GitHub Releases;
  `setup-release-binary` resolves and caches them. No new third-party Actions
  beyond the pinned `jdx/mise-action` and `Swatinem/rust-cache`; pin runner
  images and action SHAs. E2E app jobs need repository secrets and skip fork
  pull requests; the Renovate validator uses the registry proxy when secrets
  are available and otherwise pulls the public image.
- Do not add new shell e2e scripts; extend Astrarium instead. `e2e/` contains
  only shared inputs (kind config, shared values and Argo CD overlay); e2e app
  metadata lives in `<source.path>/tests/e2e.yaml` keyed by Application name
  (and `e2e/schema.json` describes that file).
- Agent workflow: define shared interfaces first, then parallelize by module
  in separate worktrees. The manager reviews each change for API consistency,
  idiom, security, and tests before merging.

## Vendored manifests

- Vendored upstream manifests (for example the Argo CD install bundle) are
  tracked by `revendor/catalog.toml` and one lock per component. Never
  hand-edit a vendored file or its lock: the bytes, digest, size, source
  reference, and the files that reference them must stay consistent.
- Use `revendor plan <component|group> --latest|--to <version> --changeset <path>`,
  `revendor update <component> --latest`, and `revendor adopt <component>` to
  change a component. Inspect state with `revendor outdated [--json]` and
  `revendor check`; `revendor verify` re-downloads the locked artifact and
  proves its digest. `revendor plan` exits 2 when there is nothing to do, not
  ready, or refused; exit 1 is an error.
- `mise run validate:vendored` runs `revendor check` offline over the catalog,
  locks, files, and references. It is required in CI and must pass on every
  pull request.
- `.github/workflows/revendor-updates.yaml` runs daily and opens one pull
  request per update unit (an ungrouped component or a configured group in
  `revendor/catalog.toml`) through `revendor publish` using the fine-grained
  `REVENDOR_TOKEN` PAT. A bot pull request that has become conflicting is
  regenerated from `main`; `revendor plan --refresh` forces a mergeable one.
  The PAT must be able to read public repositories for upstream releases (the
  workflow `GITHUB_TOKEN` cannot) and write Contents and Pull requests here.
  Publishing also requires the `REVENDOR_PUBLISH` repository variable; without
  it, updates are planned and validated but never published. Each update is
  validated with `mise run validate:kustomize` and `mise run lint:yaml` before
  it is published.
- `.github/workflows/rust-ci.yaml` runs the Revendor format, Clippy, test,
  documentation, and release-build gates for the `revendor` workspace.
  `.github/workflows/rust-release.yaml` publishes `revendor-vX.Y.Z` binaries.
  Bump the workspace version and publish the release. The scheduled and
  validation workflows resolve the newest published Revendor release at run
  time and verify its checksum and build provenance before use; there is no
  version pin to update.
- Revendor release-note rendering (`revendor-core`'s `changeset/release_notes`)
  follows Comrak's parse AST -> mutate nodes -> format once workflow. Prefer
  real AST nodes (for example `NodeValue::Link` with a label child) over
  temporary in-band placeholder strings for anything known during that pass.
  Comrak's `NodeValue` is non-exhaustive with no custom-node variant, and
  `format_commonmark` has no plugin/formatter hook (`create_formatter` and
  `format_document_with_formatter` only customize HTML). `NodeValue::Raw` is
  for programmatic verbatim output, not sentinel bookkeeping. Deferred
  placeholders are only needed where an async check (issue existence between
  parse and render) forces them; keep that state typed rather than encoding
  ad-hoc kind tags in the rendered text.

## Checks

Install the pinned CI tools with `mise install --locked`.

Astrarium workspace checks (from `astrarium/`):

```bash
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features
cargo build --locked --release
./target/release/astrarium doctor
```

The same gates run through mise from the repository root (`rust:fmt`,
`rust:clippy`, `rust:test` and `rust:build` use `astrarium/Cargo.toml`;
`revendor:fmt`, `revendor:clippy`, `revendor:test` and `revendor:build` use
`revendor/Cargo.toml`). Run `mise tasks` to list the available tasks and their
descriptions. Repository checks:

```bash
mise run lint                               # jactionlint, zizmor, ShellCheck, YAML
mise run validate                           # Kustomize, Helm, chart cases, e2e contract, dashboards, vendored
mise run validate:helm                      # every chart
mise run validate:helm spegel               # one chart, useful while iterating
mise run validate:vendored                  # vendored manifests match their locks
mise run validate:vector                    # needs PyYAML and helm repos from astrarium.toml
mise run rust                               # Astrarium and Revendor fmt, Clippy and tests
mise run check                              # lint + validate + rust
mise run 'lint:*'                           # run a task group
mise run --tag validate                     # select every validation task
./hack/ci/validate-ci-images.sh stalwart    # registry image preflight (needs registry login)
./hack/ci/prepare-ci-images.sh              # pre-pull host images through the registry
git diff --check
```

- `astrarium/Cargo.toml` limits `dev`/`test` debug info to
  `line-tables-only` for workspace crates and disables it for dependencies, so
  backtraces keep file:line only.
- `validate-helm.sh` renders each chart with its default `values.yaml` and
  every values file referenced by `applications` or `applicationSets` in
  `apps/values.yaml`. Unreferenced values files such as `values-kind.yaml` are
  not validated; when you change one, check it with
  `helm template <chart> -f <chart>/<file>`.
- `mise run lint` runs jactionlint, zizmor, ShellCheck and YAML lint. CI also
  runs `renovate-config-validator --strict renovate.json`. Pin workflow actions
  to commit SHAs.
- Tools are pinned in `mise.toml`; checksums and download URLs live in
  `mise.lock`. After changing a tool, refresh them with `mise lock`, never by
  hand. The mise CLI version lives in the `jdx/mise-action` `version` inputs
  and `renovate.json`'s `constraints.mise`; `min_version` is only a floor.
- CI sets `MISE_AUTO_INSTALL=false`. `jdx/mise-action` installs each job's
  tools with the workflow token; later mise commands must not auto-install
  missing tools or resolve all configured tools (avoid bare `mise exec`). Later
  steps that need GitHub access get `GITHUB_TOKEN`; mise does not read
  `GH_TOKEN`.

## E2E (kind + Argo CD)

Astrarium is the only e2e runner. `astrarium.toml` uses the typed `[catalog]`
adapter; source-relative `tests/e2e.yaml` files supply the e2e metadata,
`e2e/kind.yaml` the cluster layout, and `e2e/argocd` the headless Argo CD
overlay. `apps/values.yaml` and every `tests/e2e.yaml` begin with a
`# yaml-language-server: $schema=...` comment pointing at the corresponding
generated JSON Schema 2020-12 file by relative path.
`E2E required` is the stable check for the branch ruleset: the workflow runs
on every pull request (no path filter), the `plan` job selects apps from the
diff, and the aggregate fails if any matrix job fails or if apps were selected
but could not run (fork pull requests without secrets). Source/build input or
e2e workflow changes build Astrarium from source. A change limited to
`setup-release-binary` sets `smoke` instead of `source` and uses the released
binary so the changed action is exercised. When one of those changes selects
no apps, same-repository pull requests and pushes fall back to the
`mosquitto` smoke app; fork pull requests skip the fallback.

```bash
astrarium plan --all
astrarium run --app mosquitto
astrarium run --all --keep-cluster
astrarium run --app spegel --reuse-cluster --fast-fail
```

- Iterate locally with `--keep-cluster` on the first run, then
  `--reuse-cluster`. The cluster name comes from `[cluster].name`; Astrarium
  only deletes clusters named `astrarium` or prefixed with `astrarium-`.
- Container pulls use `registry.rwx.im` through path-prefixed containerd
  mirrors. `astrarium.toml` sets `override_path = true` and
  Astrarium generates the node Docker `config.json` from
  `ASTRARIUM_REGISTRY_USER` and `ASTRARIUM_REGISTRY_PASSWORD` and mounts it at
  `/var/lib/kubelet/config.json` on every node. Its `auths` entries are keyed by
  the upstream image hosts (docker.io, ghcr.io, ...), because kubelet chooses
  credentials before containerd applies the mirror. An explicit
  `ASTRARIUM_REGISTRY_AUTH_FILE` overrides generation. CI supplies the
  `REGISTRY_USER` and `REGISTRY_PASSWORD` secrets. Mirrors set
  `fallback = false`, so a failed mirror never pulls directly from the upstream
  or leaks the credentials to it. Host-side images are pre-pulled and retagged
  by `hack/ci/prepare-ci-images.sh`; do not prefix image names in charts or
  manifests.
- `--trace-file diagnostics/astrarium-trace.json` writes OTLP JSON that Jaeger
  UI can open through Search → Upload. The e2e workflow passes
  `--no-telemetry` alongside it so CI needs no Jaeger container or OTLP
  collector; `astrarium/compose.yaml` is only for an optional local UI.
- Kind overrides are picked up automatically: `<chart>/values-kind.yaml` for
  Helm, `<app>/overlays/kind/` for Kustomize. CI only runs apps whose path,
  Application values, catalog entry or shared Astrarium input changed.
  Preview the selection with `astrarium plan --base origin/main`.
- Kind cannot decrypt production SealedSecrets. Disable them or replace them
  in the kind values/overlay.
- Helm cannot clear base values: `{}` merges and `null` is dropped. Design
  values so that empty means "feature off" (for example
  `zigbee2mqtt` `coordinator.devicePath`).
- Astrarium relies on Argo CD sync plus diagnostics. Static chart validation
  still happens in `hack/ci/validate-helm.sh`.
- E2E probes carry `app.kubernetes.io/component: e2e-probe` and
  `e2e.uplink.io/app: <release>` labels. `hack/ci/validate-e2e-contract.sh`
  enforces the shared probe contract. Shared probe image/timeout defaults live
  in `e2e/values-common.yaml` and are injected as `global.e2e`.
- Apps can opt into the generic in-cluster upgrade test with an `upgrade`
  block in their source-relative `tests/e2e.yaml`. Upgrade tests are Helm-only;
  the catalog adapter rejects an `upgrade` block on a Kustomize Application.
  `astrarium upgrade` installs into
  `<namespace>-rollout-<run>` with `upgrade.from_values` (a pinned previous
  image/config), upgrades to the current values, then checks pod replacement,
  marker persistence and PVC retention. `from_revision` is unsupported. The e2e workflow runs it with
  `--reuse-cluster --no-deploy` after `run --keep-cluster`. Do not add a
  per-app shell script.

## Probe conventions

- Helm probes are Helm hooks with `post-install,post-upgrade` (Argo CD maps
  these to PostSync), delete policy `before-hook-creation,hook-succeeded`, and
  a bounded `activeDeadlineSeconds`. Gate them on `.Values.e2e.enabled`.
  `helm.sh/hook: test` never runs under Argo CD. Reference implementations:
  `grafana/templates/e2e/`, `spegel/templates/e2e/checks.yaml`.
- Kustomize probes render from `<source.path>/overlays/kind` when present and
  use Argo CD hook annotations (`argocd.argoproj.io/hook: PostSync`,
  `argocd.argoproj.io/hook-delete-policy: BeforeHookCreation,HookSucceeded`)
  plus Job-level `app.kubernetes.io/component: e2e-probe` and
  `e2e.uplink.io/app: <name>` labels (for example `mosquitto/overlays/kind/job.yaml`).
  E2e metadata and schema files reject unknown fields (`additionalProperties:
  false` in `e2e/schema.json`).
- Probe RBAC must be normal resources, not hooks. Argo CD's hook cleanup for
  passive resources does not follow Helm's per-hook lifecycle.
- Never set `spec.selector` on probe Jobs; the server-side validation in CI
  catches hand-written selectors.
- Scripts run under BusyBox `/bin/sh`:
  - Use `set -euo pipefail`.
  - Parse API JSON in a whitespace-tolerant way (the output may be indented).
  - Treat only HTTP 404 as "deleted".
  - A metric check must fail when the metric is absent, not treat it as zero.
  - Read ports from chart values instead of hardcoding them.
- A probe must be idempotent, or declare its cold-start preconditions in the
  app's source-relative `tests/e2e.yaml` entry (`requires_fresh_image`,
  `retry_limit: 0`, `stale_probe_resources`), as Spegel does. Recreate the
  cluster rather than reusing it when validating cold-image or DHT behaviour.

## Chart conventions

- Wrapper charts pin their upstream dependency in `Chart.yaml`/`Chart.lock`.
  `charts/*.tgz` is gitignored.
- Do not set empty `image.tag`/`image.digest` overrides on upstream charts.
  An explicit empty value replaces the upstream digest pin.
- New local charts follow the recent ones (`magistr`, `zigbee2mqtt`, `zeta`):
  - ship `values.schema.json`
  - name template files after the resource kind
    (`poddisruptionbudget.yaml`, not `pdb.yaml`)
  - mark Renovate tracking of `appVersion` with a
    `# renovate: datasource=... depName=...` comment in `Chart.yaml`
- Images pinned in `values-kind.yaml` need a `# renovate:` comment on the
  line before them.
- Never commit plaintext Secrets. SealedSecrets come from per-app
  `make secrets` (`op2secret | kubeseal`), which needs 1Password and cluster
  access. Ask the user to regenerate them.
- To register a new app: add a project, namespace and `applications` entry
  in `apps/values.yaml`, and add a row to the `README.md` table. An
  additional instance of an existing chart is an `applicationSets` element
  instead.

## Cluster / containerd

- Image pulls go through `registry.rwx.im`. The mirrors in `astrarium.toml`
  store repositories as `registry.rwx.im/<upstream>/<repo>` and require
  `override_path = true`; containerd otherwise appends `/v2` to the mirror
  path. Node authentication is the plain Docker config mounted at
  `/var/lib/kubelet/config.json`, not an imagePullSecret.
- This repo has no Ansible or Kubespray playbooks. Document the node
  settings an app needs in that chart's README.
- The production cluster runs containerd 2.3. `discard_unpacked_layers` must
  stay false or omitted, or Spegel cannot serve layers. Kind's base config
  sets it to true, so `e2e/kind.yaml` patches it. Verify the effective
  value with `containerd config dump`, not by reading a config file. Details
  are in `spegel/README.md`.
