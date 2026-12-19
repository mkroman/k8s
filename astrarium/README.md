# Astrarium

Clockwork test orchestration for Kubernetes GitOps.

Astrarium is a generic end-to-end test orchestrator for Argo CD-based GitOps
repositories. It replaces the ad-hoc shell harness in `hack/e2e/` with a typed
Rust tool that renders an app's Helm chart or Kustomize overlay, serves the
packaged chart over HTTP, creates the Argo CD resources directly, waits for the
app to become healthy, and emits diagnostics and OpenTelemetry traces.

The project directory is `astrarium/`; the binary, crate and release tag prefix
are `astrarium`, and the suite manifest is `astrarium.toml` at the repository
root.

## Status

The workspace, native manifest, command-line shell, telemetry bootstrap and
the local compose stack are in place. `astrarium run --app <name>` is working
end-to-end for the Kustomize and Helm smoke apps (`mosquitto`,
`cert-manager`, `prometheus-operator`, `monitoring`, and the cold-image
`spegel` probe). See `rfd/README.md` and the RFDs for the design, and
`../astrarium.toml` for this repository's suite.

## Quick start

```bash
# From this directory.
cargo build --release
./target/release/astrarium doctor

# From the repository root.
export REGISTRY=registry.rwx.im
docker login "${REGISTRY}"
./hack/ci/prepare-ci-images.sh
docker compose -f astrarium/compose.yaml up -d
astrarium/target/release/astrarium plan --all
astrarium/target/release/astrarium run --app mosquitto
astrarium/target/release/astrarium upgrade --app stalwart
```

Astrarium pulls workload images through the path-prefixed registry proxy
configured in `astrarium.toml`. For local runs, set the credentials; Astrarium
generates a plain Docker config with the upstream host names and mounts it
read-only at `/var/lib/kubelet/config.json` on every kind node:

```bash
export ASTRARIUM_REGISTRY_USER=...
export ASTRARIUM_REGISTRY_PASSWORD=...
```

`ASTRARIUM_REGISTRY_AUTH_FILE` can point at an existing plain Docker config
instead. The e2e workflow supplies the `REGISTRY_USER` and `REGISTRY_PASSWORD`
repository secrets. Host-side pulls (`kindest/node`, Jaeger) are pre-pulled
through the proxy and retagged by `hack/ci/prepare-ci-images.sh`.

`astrarium doctor` checks `helm`, `kustomize`, `kind` and the manifest paths.
`plan` selects apps from a Git diff (M3) or explicitly with `--all`/`--app`.
`run` creates a kind cluster, installs Argo CD, and deploys the selected apps.
`upgrade` first deploys the app and its prerequisites through the same path,
then installs the chart with `upgrade.from_values` (a pinned previous image or
configuration) into a disposable `<namespace>-rollout-<run>` namespace. It
upgrades to the current chart values, waits for the StatefulSet to replace the
pod, and verifies the data marker and PVC retention. With `--reuse-cluster --no-deploy` it tests an app that is already
running, which is how the e2e workflow exercises it after `run` has kept the
cluster.

### Repository change scopes

`astrarium changes` evaluates repository-owned CI scopes from
`.github/changes.toml` and reports a deterministic decision that workflows can
consume after a release. The repository policy stays declarative: selectors
operate on repository-relative paths, chart directories discovered from the
base and head trees, and Kustomization roots discovered the same way. No
repository paths are hardcoded in the binary, and `astrarium plan` app
selection is unchanged.

```bash
astrarium changes --list-scopes
astrarium changes --list-scopes --json
astrarium changes --scope helm --json
astrarium changes --scope helm --base origin/main --json
astrarium changes --scope helm --all --json
```

The changes subcommand accepts its own `--config PATH` (default
`.github/changes.toml`), independent of the suite manifest `--config` and
`ASTRARIUM_CONFIG` used by the other commands. `--config` must be a clean
relative or absolute path without `.` or `..` components; leading `./`,
interior `./` and any `..` component are rejected before the file is read with
a non-zero error. Relative paths are resolved once against the current working
directory; that clean path is used both to load the configuration and to
detect configuration changes relative to the repository work tree.

#### Configuration

```toml
schema_version = 1

[scopes.<name>]
selector = "paths" | "charts" | "kustomizations"
# paths selector only:
include = ["**/*.yaml"]
exclude = [".github/workflows/**"]
# shared inputs for every selector:
full_on = ["apps/values.yaml"]
```

Configuration parsing rejects unknown fields and validates every pattern
eagerly. Patterns are repository-relative, use `/`, and support `*` and `?`
inside one segment plus a whole `**` segment matching zero or more segments. A
trailing `/**` matches paths beneath the directory.

- `paths` matches changed paths against `include` and `exclude`. A match
  decides `run_full` with empty targets; no match skips the scope.
- `charts` discovers directories containing `Chart.yaml` in both trees.
  Changed paths under a chart select that chart as a target. A chart directory
  that exists in the base tree and is missing from the head tree (removed or
  moved) forces `run_full`.
- `kustomizations` discovers directories containing `kustomization.yaml` or
  `kustomization.yml` in both trees. A changed path selects its deepest
  enclosing root as a target; a removed or moved root forces `run_full`.
- A changed path matching `full_on` forces `run_full`. For a clean
  configuration path, a change to that file forces `run_full` with reason
  `config_changed` for every scope. Config-change tracking fails closed: if the
  clean path or any component is a symbolic link in the base tree, head tree
  or work tree, if a component is a non-tree intermediate or a non-blob final
  Git entry (for example a gitlink submodule), or if resolution escapes the
  work tree or inspection fails, evaluation returns `run_full` with an
  `uncertain` reason instead of following arbitrary symlink targets.

#### Output contract

`--json` writes exactly one JSON document to stdout; warnings and other
diagnostics go to stderr:

```json
{
  "schema_version": 1,
  "scope": "helm",
  "base": "<sha>",
  "head": "<sha>",
  "decision": "skip" | "run" | "run_full",
  "targets": ["..."],
  "uncertain": false,
  "reasons": [{"kind": "changed", "paths": ["..."]}]
}
```

`base` and `head` are nullable when a revision cannot be resolved, such as
`--all` on a root commit or outside a repository, or an unresolved GitHub
event. Reason kinds are `changed` and `full_on` (`paths`), `config_changed`
(`paths`), `unit_removed` (`units`), `all`, and `uncertain` (`message`). A
`run` decision has sorted, non-empty targets. A `run_full` decision has empty
targets. A `skip` decision has empty targets and reasons and `uncertain:
false`.

Without `--json`, output is a concise human summary. `--list-scopes` prints
the configured names one per line, or a JSON array of names with `--json`.

#### Git resolution and `--github`

Explicit `--base` and `--head` (default `HEAD`) override GitHub event
resolution and compute a local merge base. In local mode, when `--base` is
omitted it defaults to the first parent of the head commit. With `--github`,
Astrarium reads the GitHub Actions environment and event JSON directly:

- `pull_request`: prefer the first parent of the checked-out merge commit
  (`HEAD` with at least two parents), else compute a merge base with
  `origin/<GITHUB_BASE_REF>`, else compute a merge base with
  `pull_request.base.sha` from `GITHUB_EVENT_PATH`.
- `push`: use the nonzero `before` commit from `GITHUB_EVENT_PATH`.
- `workflow_dispatch` or a missing/unknown event is uncertain.

Any shallow history, missing object, unreadable tree or unresolved event range
fails closed with exit status 0, `decision: "run_full"`, `uncertain: true`, a
warning on stderr and an `uncertain` reason. Invalid configuration, dot
component config paths, unreadable configuration files (including failing
symlinks), usage errors and unknown scopes exit non-zero. `--all` forces
`run_full` with reason `all` without consulting the diff.

The scope policy in `.github/changes.toml` covers the current workflow and
script inputs, including YAML, Helm, Kustomize, dashboards, vendored catalog
and lock inputs, automation linters, both Rust workspaces, Astrarium e2e
source/smoke triggers and Vector. The manifest and automation validation
workflows run unconditionally in this change. Workflows resolve the newest
released Astrarium binary, so they can migrate to `astrarium changes` only
after a release publishes the command; keep this policy aligned with the
workflow inputs until then.

### Trace files

`run` can also write an OTLP JSON trace file:

```bash
astrarium run --app mosquitto --trace-file diagnostics/astrarium-trace.json
```

The file is valid OTLP JSON (`resourceSpans`/`scopeSpans`/`spans`) and can be
loaded into Jaeger UI with **Search → Upload** (the file upload control is
enabled by default). Jaeger 2.23 accepts OTLP JSON directly; no collector or
storage backend is needed to inspect an uploaded file. The e2e workflow uploads
the file as an `astrarium-<app>-trace` artifact on every run.

## Design

- **Manifest first.** `astrarium.toml` is the source of truth for the test
  suite. Native `[[projects]]`, `[[namespaces]]`, `[[apps]]` and
  `[[helm_repositories]]` tables remain supported. This repository opts into
  the read-only `[catalog]` adapter, which imports its existing
  `apps/values.yaml` and `hack/e2e/apps.yaml` before validation, plus a
  `[catalog].common_values` file such as `hack/e2e/values-common.yaml`.
  Astrarium creates `Namespace`, `AppProject` and `Application` objects
  directly; it does not bootstrap the production `apps` chart.
- **Only three external CLI programs.** The Rust binary invokes `helm`,
  `kustomize` and `kind`. Git access uses `gix`, Kubernetes access uses `kube`,
  HTTP uses `reqwest`, and dates/times use `jiff`. Cold-image removal and node
  containerd checks use the Docker API through `bollard`, never the `docker`
  CLI.
- **A real chart repository.** Helm apps are packaged as-is and rendered by
  Argo CD with a typed `valuesObject`. Kustomize apps are rendered locally and
  wrapped in a tiny Helm chart so hooks and sync waves behave like Helm.
- **One trace per run.** OpenTelemetry spans follow the CI/CD semantic
  conventions (`cicd.pipeline.*`) with `astrarium.*` custom attributes and
  low-cardinality span names. Jaeger lives in `compose.yaml`; kind nodes pull
  workload images through the registry proxy configured in `astrarium.toml`.
- **Boring, explicit Rust.** Rust 2024, `foo.rs` + `foo/` module layout (never
  `foo/mod.rs`), domain modules, newtypes for semantic strings, `thiserror` in
  libraries, `miette` at the CLI boundary, and no `unwrap`/`expect` in
  production code.

## Workspace

```
Cargo.toml                  workspace, resolver = 3
rust-toolchain.toml          Rust 1.100.0
compose.yaml                 Jaeger
rfd/                         Request for Discussion documents
crates/astrarium/            CLI, telemetry bootstrap, miette diagnostics
crates/astrarium-kube/       Kubernetes API, probes, Argo CD and kind clusters
crates/astrarium-observability/ failure diagnostics and OpenTelemetry telemetry
crates/astrarium-render/     Helm/Kustomize rendering and the local chart repository
crates/astrarium-runtime/    run and upgrade orchestration
crates/astrarium-selection/  Git-backed change selection
crates/astrarium-suite/      suite manifest, semantic value types, plan model
crates/astrarium-test-support/ centralized test fakes
crates/astrarium-toolchain/  command execution, redaction, host discovery
examples/minimal/            a minimal manifest
```

The workspace is layered. Each crate depends only on the layers below it, and
a lower layer never imports a higher one:

- `astrarium-suite` is the base. It owns the pure suite model: the manifest,
  semantic value types re-exported from the crate root, the plan model, the
  shared `Clock` and `Poll` primitives, and Kubernetes document
  splitting. It depends on no other workspace crate and does not depend on
  `gix`.
- `astrarium-selection` depends on `astrarium-suite` and owns the `gix`-backed
  change selection. It never shells out to `git`.
- `astrarium-toolchain` depends on `astrarium-suite` and owns the external
  process boundary: command execution, credential redaction and host
  discovery.
- `astrarium-render` depends on `astrarium-suite` and `astrarium-toolchain` and
  owns Helm and Kustomize rendering plus the local chart repository.
- `astrarium-kube` depends on `astrarium-suite` and `astrarium-toolchain` and
  owns the cluster boundary: the Kubernetes API, probes, Argo CD resources and
  installation, and the kind cluster lifecycle. It never depends on rendering.
- `astrarium-observability` depends on `astrarium-suite`, `astrarium-toolchain`
  and `astrarium-kube` and owns failure diagnostics and the OpenTelemetry and
  `tracing` stack. `astrarium-runtime` depends on it, so the orchestration crate
  does not compile the exporter or subscriber.
- `astrarium-runtime` depends on the lower libraries and owns run and upgrade
  orchestration. It does not re-export the lower crates; callers import each
  layer directly.
- `astrarium` is the top layer: the `clap` CLI, the terminal and `miette`
  boundary, and process setup. It depends on `astrarium-runtime` for
  orchestration, `astrarium-observability` for telemetry, `astrarium-selection`
  for change selection, and on the lower crates whose types it names directly.
- `astrarium-test-support` depends on the libraries and provides centralized
  fakes for the test suites. It is a dev-dependency only; production code never
  depends on it.

## Checks

```bash
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features
cargo build --locked --release
./target/release/astrarium doctor
```

The Rust CI, release, and E2E workflows are in place. The e2e workflow builds
the tool for source changes and downloads the latest attested release for
app-only changes. The legacy shell harness has been removed.

## CI and releases

- `.github/workflows/rust-ci.yaml` runs formatting, Clippy, tests, docs and a
  release build for changes under `astrarium/`, `astrarium.toml`, and the
  Astrarium workflows/action through `.github/actions/rust-workspace-ci` with
  `project: astrarium`; the `Astrarium Rust required` check reports the result.
- `.github/workflows/rust-release.yaml` runs on `astrarium-v*` tags, checks the
  tag against the workspace version, and publishes
  `astrarium-<version>-<target>.tar.gz` for the `x86_64` and `aarch64`
  `linux-gnu` and static `linux-musl` targets, with bash/zsh/fish completions
  and `SHA256SUMS`.
- `.github/workflows/astrarium-e2e.yaml` runs on app and harness changes. It
  builds the tool once when `astrarium/**` or `astrarium.toml` changes,
  otherwise uses the latest attested release. The plan job selects apps from
  the diff and fans out one job per selected app. Each job logs in with
  `docker/login-action`, runs `hack/ci/validate-ci-images.sh` before creating a
  cluster, pre-pulls the host-side images through the registry proxy, and
  uploads the trace and diagnostics. A manual dispatch runs the whole suite or
  one named app.
- `.github/actions/setup-release-binary/action.yml` with `binary: astrarium`
  resolves the latest attested release, downloads and verifies its binary, and
  caches `~/.local/bin/astrarium` by version, OS and architecture. There is no
  version pin to update.

To cut a release, update the workspace version, commit, then push a matching
tag:

```bash
git tag astrarium-v0.1.1
git push origin astrarium-v0.1.1
```

## License

MIT OR Apache-2.0.
