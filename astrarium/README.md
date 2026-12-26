# Astrarium

Clockwork test orchestration for Kubernetes GitOps.

Astrarium is a generic end-to-end test orchestrator for Argo CD-based GitOps
repositories. It replaces the ad-hoc shell harness with a typed Rust tool that
renders an app's Helm chart or Kustomize overlay, serves the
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
# Optional local Jaeger UI for live OTLP traces.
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
repository secrets. Host-side pulls (`kindest/node` and the optional Jaeger
image) are pre-pulled through the proxy and retagged by
`hack/ci/prepare-ci-images.sh` while the internal image operations below are
disabled by default.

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

### Image preflight and host image pre-pull

Astrarium has generic, default-off image operations intended to replace
repository-specific CI image scripts in a later release:

- `[cluster] preflight_images = true` checks that every image rendered for the
  selected apps (plus configured upgrade baselines) and every explicit kind
  node image exists in the configured registry mirrors before any kind cluster
  is created. It renders Helm apps through the isolated `TemplateRenderer`
  with the same values order as `run` (common values, app values including
  `values-kind.yaml`, then inline values), and for an enabled
  `upgrade.from_values` baseline appends `from_values` and disables `e2e`
  last. Baseline renders reuse the app's release name and namespace for image
  discovery rather than the derived `-rollout-<run>` namespace/release used by
  the in-cluster upgrade rollout. Kustomize apps run `kustomize build` against
  the same `overlays/kind` source selection as `run`. Container images are
  extracted recursively from rendered manifests using only string values for
  the exact key `image`; this is a deliberately narrow heuristic, so keys such
  as `imageName` or references assembled only by templates/operators outside
  that field are not extracted. References are validated against the Docker
  distribution reference grammar before mirror lookup: lowercase repository
  components with Docker separators (`[._]`, `__` or one or more `-`), tags
  `[A-Za-z0-9_][A-Za-z0-9._-]{0,127}`, digests with a letter-first algorithm
  (`[A-Za-z][A-Za-z0-9]*(?:[-_+.][A-Za-z][A-Za-z0-9]*)*`) and at least 32
  hexadecimal characters, valid registry authorities and ports `1..=65535`,
  and bracketed IPv6 registries.
- Mirror configuration is validated with the same shared rules as kind
  cluster creation. Upstreams must be valid Docker registry authorities
  (proper DNS labels, IPv4, bracketed IPv6 or `localhost`, with numeric ports
  `1..=65535`; single-label non-`localhost` upstreams without a port are
  rejected because Docker would treat them as Docker Hub namespaces). Mirror
  endpoint URLs must be valid http(s) URLs with valid host labels and ports
  and may use single-label service names such as `http://registry` for
  containerd; endpoint credentials, queries and fragments are rejected, and
  endpoint validation errors never echo the raw endpoint text. Duplicate mirror directories (including
  Docker Hub's `registry-1.docker.io` alias) and duplicate endpoints are
  rejected, Docker Hub upstream aliases (`registry-1.docker.io` and
  `index.docker.io`) are normalized to `docker.io`, and manifest URLs are built
  with URL path-segment APIs. Host-side
  Docker pre-pull rejects single-label mirror endpoints without a port even
  though containerd accepts them.
- Checks use the registry v2 manifest API through the mirror endpoints
  (`reqwest` with TLS, a 30s request timeout, a 10s connect timeout, up to 16
  concurrent manifest checks, and three attempts with 1s/2s backoff for 5xx,
  408, 429 and transport failures; 404 fails immediately). A
  401 response inspects all `WWW-Authenticate` header values and all
  comma-separated challenges, joins duplicate `scope` parameters with spaces,
  and prefers Bearer over Basic. A Bearer challenge requests a token using the
  configured registry credentials (`ASTRARIUM_REGISTRY_AUTH_FILE`, or
  `ASTRARIUM_REGISTRY_USER`/`ASTRARIUM_REGISTRY_PASSWORD`); HTTP token realms
  are refused for HTTPS mirror endpoints and realms with user information are
  always rejected. All missing or unreachable images are reported in one
  aggregated error before cluster creation. An image whose upstream host has no
  configured mirror is skipped with a warning and counted in the summary; if
  no image at all could be checked because no configured mirror matched (for
  example an empty `[registry].mirrors` with `enabled = true`), preflight fails
  and lists those images instead of reporting success. Kind node images come
  from `[cluster] node_image`, otherwise from explicit `nodes[].image` entries
  in `[cluster] kind_config`; if the node image list is missing or partial,
  preflight warns that kind's default node image was not checked and still
  checks the explicit images and selected apps.
- `[cluster] prepull_host_images = true` pre-pulls explicit kind node images
  through the configured mirrors with the Docker API (via `bollard`, never the
  `docker` CLI), retags them to their original references and inspects the
  result before kind starts. `[cluster] node_image` or an explicit
  `nodes[].image` on every node in `[cluster] kind_config` is required; missing
  or partial explicit node images fail before cluster creation. Pulls are
  bounded to three attempts with backoff, each attempt (including draining the
  Docker progress stream) times out after 600 seconds, and they never fall
  back to the upstream registry: an image with no configured mirror fails with
  a clear error. Host images that need retagging must use a plain tag because
  the Docker daemon cannot retag digest references: digest-only and
  `tag@digest` originals are rejected before pulling unless the original is
  already the exact canonical mirror-prefixed digest reference (for example
  `mirror/docker.io/repo@sha256:...`), which needs no retagging and is pulled
  and inspected directly. An already mirror-prefixed `tag@digest` reference is
  still rejected because canonicalization drops the tag. Mirror endpoint URLs
  with single-label hosts are accepted for containerd configuration, but
  host-side Docker pulls reject them because Docker treats a single-label host
  without a port as a Docker Hub namespace.
- `astrarium run --skip-image-preflight` skips both operations for that run.
  The flags are not present in the repository's `astrarium.toml` yet: they
  stay off until a new Astrarium release contains this feature and the e2e
  workflow can switch over from the legacy scripts. `run` still runs the
  operations with `--reuse-cluster`; a disabled `[registry]` (`enabled =
  false`) skips both operations. `upgrade`'s prerequisite run honors the
  manifest flags but has no skip flag of its own.

### Trace files

`run` can also write an OTLP JSON trace file:

```bash
astrarium run --app mosquitto --trace-file diagnostics/astrarium-trace.json
```

The file is valid OTLP JSON (`resourceSpans`/`scopeSpans`/`spans`) and can be
loaded into Jaeger UI with **Search → Upload** (the file upload control is
enabled by default). Jaeger 2.23 accepts OTLP JSON directly; no collector or
storage backend is needed to inspect an uploaded file. The e2e workflow runs
Astrarium with `--no-telemetry --trace-file`, so it writes the trace file
without sending OTLP to Jaeger or starting `compose.yaml`; `compose.yaml` is
only for an optional local Jaeger UI. The workflow uploads the file as an
`astrarium-<app>-trace` artifact on every run.

## Design

- **Manifest first.** `astrarium.toml` is the source of truth for the test
  suite. Native `[[projects]]`, `[[namespaces]]`, `[[apps]]` and
  `[[helm_repositories]]` tables remain supported. This repository opts into
  the read-only `[catalog]` adapter, which imports its existing
  `apps/values.yaml` and per-application `tests/e2e.yaml` metadata selected by
  `[catalog].e2e_file` (a legacy central e2e metadata file remains optional for
  other suites) before validation, plus a `[catalog].common_values` file such
  as `e2e/values-common.yaml`. `[catalog].defaults.upgrade` and
  `[catalog].helm_repositories` hold shared upgrade defaults and chart
  repositories. Astrarium creates `Namespace`, `AppProject` and `Application`
  objects directly; it does not bootstrap the production `apps` chart.
- **Only three external CLI programs.** The Rust binary invokes `helm`,
  `kustomize` and `kind`. Git access uses `gix`, Kubernetes access uses `kube`,
  HTTP uses `reqwest`, and dates/times use `jiff`. Cold-image removal, node
  containerd checks and host image pre-pull use the Docker API through
  `bollard`, never the `docker` CLI.
- **A real chart repository.** Helm apps are packaged as-is and rendered by
  Argo CD with a typed `valuesObject`. Kustomize apps are rendered locally and
  wrapped in a tiny Helm chart so hooks and sync waves behave like Helm.
- **One trace per run.** OpenTelemetry spans follow the CI/CD semantic
  conventions (`cicd.pipeline.*`) with `astrarium.*` custom attributes and
  low-cardinality span names. An optional local Jaeger UI lives in
  `compose.yaml`; CI uses `--no-telemetry --trace-file`. Kind nodes pull
  workload images through the registry proxy configured in `astrarium.toml`.
- **Boring, explicit Rust.** Rust 2024, `foo.rs` + `foo/` module layout (never
  `foo/mod.rs`), domain modules, newtypes for semantic strings, `thiserror` in
  libraries, `miette` at the CLI boundary, and no `unwrap`/`expect` in
  production code.

## Shared e2e inputs

Per-application e2e metadata lives next to each chart or source directory in
`<source.path>/tests/e2e.yaml`, keyed by Application name under
`applications:`. An entry opts the Application into the suite and carries its
prerequisites, resources, Prometheus targets, timeouts, cold-image settings,
upgrade tests and `probe` opt-in flag. Applications sharing a source directory
share one file (`vector-agent` and `vector-aggregator` are both in
`vector/tests/e2e.yaml`). Files under source directories not referenced by
`apps/values.yaml` (such as the dormant `zigbee2mqtt/tests/e2e.yaml`) are
ignored until the Application is restored.
`[catalog].e2e_file = "tests/e2e.yaml"` sets the per-source lookup path; a
legacy central `[catalog].e2e` file remains supported for other suites.
Kustomize Applications render `<source.path>/overlays/kind` when present and
run probes as Jobs carrying Argo CD hook annotations
(`argocd.argoproj.io/hook: PostSync`,
`argocd.argoproj.io/hook-delete-policy: BeforeHookCreation,HookSucceeded`)
plus the standard probe labels; Helm probes use Helm hook annotations. The
generic `upgrade` test is Helm-only, and the catalog adapter rejects a
Kustomize Application that declares an `upgrade` block.

`e2e/schema.json` is generated from the Rust catalog model with
`SchemaSettings::draft2020_12()` and validates these per-application files
strictly: `E2eFile`, `E2eApp` and nested metadata types reject unknown fields
and emit `additionalProperties: false` in JSON Schema 2020-12. Retained
`extra_manifests` paths are validated at catalog load as clean
repository-relative paths (for example
`argo-cd/overlays/production/manifests/repository.cr-agentgateway-dev.yaml`);
runtime consumption remains unchanged. `apps/values.yaml` and each
`<source.path>/tests/e2e.yaml` start with a YAML Language Server magic comment
pointing at the relative `values.schema.json` / `e2e/schema.json` path.
`apps/values.schema.json` describes `apps/values.yaml` alone. Integration
tests keep both schemas fresh and parse every repository `tests/e2e.yaml`
file, including dormant directories. Because the metadata files live inside
the application source directories, normal change selection picks the
affected app without adding them to shared paths.

The `e2e/` directory holds only cluster-wide shared Astrarium inputs, not a
separate harness:

- `e2e/kind.yaml` is the kind cluster layout, including the kubeadm and
  containerd patches used by the registry mirrors and the Spegel probe. Node
  images are pinned explicitly on every node.
- `e2e/values-common.yaml` holds shared Helm values such as the `global.e2e`
  probe image and timeout; the catalog adapter merges it into every app.
- `e2e/argocd/` is the headless Argo CD Kustomize overlay. It runs the
  application controller and repo server while keeping the API server, UI,
  DEX, notifications and ApplicationSet controllers disabled (scaled to zero)
  until an ApplicationSet-based app/test joins e2e.
- `e2e/schema.json` is the generated JSON Schema 2020-12 schema for `tests/e2e.yaml`.

Astrarium writes containerd `hosts.toml` mirror entries for every configured
registry and generates the node Docker config from the registry credentials;
CI pre-pulls host-side images through the same `registry.rwx.im` proxy.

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
- `.github/workflows/astrarium-e2e.yaml` has `plan`, `app` and `required`
  jobs. The plan job resolves the diff base, emits the app matrix, and builds
  Astrarium once in the same job when Astrarium source/build inputs
  (`astrarium.toml`, crate sources, Cargo/toolchain/build configuration) or
  the e2e workflow file changed (sharing the binary as an artifact); Astrarium
  README, RFD, examples and compose changes are excluded from source
  selection. A change limited to `.github/actions/setup-release-binary/` sets
  `smoke` instead of `source` and uses the released-binary path so the changed
  action is exercised; other non-source changes use the latest attested release
  through the unchanged action. A source, workflow, or setup-action change
  that selects no apps from the diff falls back to the `mosquitto` smoke app
  on same-repository pull requests and pushes; fork pull requests skip the
  fallback because the authenticated `app` job cannot run there. Each `app`
  job logs in with `docker/login-action`, runs `hack/ci/validate-ci-images.sh`
  before creating a cluster, pre-pulls the host-side images through the
  registry proxy, runs Astrarium with `--no-telemetry --trace-file` (no Jaeger
  or compose stack), and uploads the trace and diagnostics. A manual dispatch
  runs the whole suite or one named app.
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
